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
import { Button } from 'nsh/base';
import type { ServiceMethods } from '../../../../../packages/plugin-sdk/src/generated/methods';
import type {
  AgentScheduleChange,
  AgentScheduleRead,
  AgentScheduledDetail,
  AgentScheduledSummary,
  AgentSession,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';

type AgentScheduleScriptTest = ServiceMethods['agent']['testScheduleScript']['input'];
import { Automations, SessionAutomationsBadge } from '../../app/Automations';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

mount(() => {
  installWorkbenchLocaleCatalog();

  const sessionMain: AgentSession = {
    id: 'session-main',
    title: 'Core Refactor',
    kind: 'agent',
    archived: false,
    pinned: false,
    updatedAt: 1_765_000_000_000,
    createdAt: 1_764_000_000_000,
    activity: 'idle',
    unread: false,
    pendingInteractions: 0,
    workspace: { path: '/Users/dev/maka' },
    permissions: { access: 'workspace_write', requestPermissions: false },
    boundaryRevision: 1,
    binding: { id: '00000000-0000-0000-0000-000000000001', permissionEpoch: 1 },
    backend: {
      kind: 'model',
      connectionId: 'main',
      modelId: 'gpt-5',
      thinkingLevel: null,
    },
  };

  const sessionRelease: AgentSession = {
    ...sessionMain,
    id: 'session-release',
    title: 'Release Pipeline',
    workspace: { path: '/Users/dev/release' },
  };

  let rev = 1;
  let activeGetCount = 0;
  const lastRpc = signal('');
  const navLog = signal('');
  const getCalls = signal(0);
  let leaveGuard: ((after: () => void) => boolean) | null = null;

  let tasks: AgentScheduledSummary[] = [
    {
      id: 't-active',
      revision: 1,
      title: 'Daily PR digest',
      sessionId: sessionMain.id,
      sessionTitle: sessionMain.title,
      workspacePath: sessionMain.workspace.path,
      schedule: { kind: 'calendar', recurrence: 'daily', anchorAt: Date.UTC(2024, 0, 1, 9, 0) },
      timezone: 'UTC',
      startsNewSession: false,
      script: false,
      approved: true,
      status: 'active',
      nextFireAt: Date.UTC(2026, 11, 4, 9, 0),
      lastFireAt: Date.UTC(2026, 11, 3, 9, 0),
      lastOutcome: 'ok',
      fireCount: 3,
      createdAt: 1_764_000_000_000,
      updatedAt: 1_765_000_000_000,
      pendingFire: null,
      lastError: null,
    },
    {
      id: 't-done',
      revision: 1,
      title: 'Finished check',
      sessionId: sessionMain.id,
      sessionTitle: sessionMain.title,
      workspacePath: sessionMain.workspace.path,
      schedule: { kind: 'once', runAt: Date.UTC(2026, 11, 2, 10, 0) },
      timezone: 'UTC',
      startsNewSession: false,
      script: false,
      approved: true,
      status: 'completed',
      nextFireAt: null,
      lastFireAt: Date.UTC(2026, 11, 2, 10, 0),
      lastOutcome: 'ok',
      fireCount: 1,
      createdAt: 1_764_000_000_000,
      updatedAt: 1_764_500_000_000,
      pendingFire: null,
      lastError: null,
    },
    {
      id: 't-expired',
      revision: 1,
      title: 'Expired alert',
      sessionId: sessionMain.id,
      sessionTitle: sessionMain.title,
      workspacePath: sessionMain.workspace.path,
      schedule: { kind: 'once', runAt: Date.UTC(2026, 11, 1, 8, 0) },
      timezone: 'UTC',
      startsNewSession: false,
      script: false,
      approved: true,
      status: 'expired',
      nextFireAt: null,
      lastFireAt: null,
      lastOutcome: null,
      fireCount: 0,
      createdAt: 1_764_000_000_000,
      updatedAt: 1_764_400_000_000,
      pendingFire: null,
      lastError: null,
    },
  ];

  const details = new Map<string, AgentScheduledDetail>([
    [
      't-active',
      {
        revision: 1,
        timezone: 'UTC',
        misfire: 'skip',
        approved: true,
        pendingFire: null,
        task: {
          id: 't-active',
          title: 'Daily PR digest',
          intent: { kind: 'text', body: 'Summarize merged PRs today.' },
          schedule: { kind: 'calendar', recurrence: 'daily', anchorAt: Date.UTC(2024, 0, 1, 9, 0) },
          effect: {
            kind: 'session',
            delivery: 'steering',
            target: {
              sessionId: sessionMain.id,
              workspace: sessionMain.workspace,
              permissions: sessionMain.permissions,
              boundaryRevision: 1,
              binding: sessionMain.binding,
            },
            model: { connectionId: 'main', modelId: 'gpt-5' },
            thinkingLevel: null,
          },
          status: 'active',
          nextFireAt: Date.UTC(2026, 11, 4, 9, 0),
          lastFireAt: Date.UTC(2026, 11, 3, 9, 0),
          fireCount: 3,
          maxFires: null,
          expiresAt: null,
          createdBy: { kind: 'user' },
          createdAt: 1_764_000_000_000,
          updatedAt: 1_765_000_000_000,
          runs: [
            {
              id: 'r-1',
              at: Date.UTC(2026, 11, 3, 9, 0),
              outcome: 'ok',
              message: 'Delivered summary to Core Refactor',
              sessionId: sessionMain.id,
            },
          ],
          lastError: null,
        },
      },
    ],
  ]);

  const computeCounts = () => {
    let active = 0;
    let paused = 0;
    let finished = 0;
    let clearableFinished = 0;
    for (const t of tasks) {
      if (t.status === 'active') active++;
      else if (t.status === 'paused') paused++;
      else {
        finished++;
        if (!t.pendingFire) clearableFinished++;
      }
    }
    return { active, paused, finished, clearableFinished, total: tasks.length };
  };

  const waiters: ((page: unknown) => void)[] = [];
  const pushPage = () => {
    const page = {
      kind: 'page',
      revision: rev,
      tasks: JSON.parse(JSON.stringify(tasks)),
      nextCursor: null,
      counts: computeCounts(),
    };
    for (const resolve of waiters.splice(0)) resolve(page);
  };

  const host = {
    query: async (_service: string, method: string, input: any) => {
      await Promise.resolve();
      if (method === 'list') {
        return {
          sessions: [sessionMain, sessionRelease],
          after: null,
          revision: 's1',
        };
      }
      if (method === 'observe') {
        return {
          session: input.sessionId === sessionRelease.id ? sessionRelease : sessionMain,
        };
      }
      if (method === 'schedules') {
        const req = input as AgentScheduleRead;
        if (req.kind === 'get') {
          if (req.taskId === 't-active') {
            activeGetCount += 1;
            getCalls.set(activeGetCount);
          }
          const found = details.get(req.taskId);
          // Return a fresh object every call (matching real RPC deserialization) to catch effect loops.
          return {
            kind: 'task',
            detail: found ? JSON.parse(JSON.stringify(found)) : null,
          };
        }
        if (req.kind === 'preview_schedule') {
          return { kind: 'schedule_preview', nextFires: [Date.UTC(2026, 11, 4, 9, 0)] };
        }
        return {
          kind: 'page',
          revision: rev,
          tasks: JSON.parse(JSON.stringify(tasks)),
          nextCursor: null,
          counts: computeCounts(),
        };
      }
      throw new Error(method);
    },
    subscribe: async (_service: string, method: string, input: any) => {
      if (method !== 'watchSchedules') throw new Error(method);
      const req = input as AgentScheduleRead;
      if (req.kind === 'session_count') {
        let first = true;
        return {
          async next() {
            if (first) {
              first = false;
              return {
                kind: 'session_count',
                revision: rev,
                active: 50,
                paused: 2,
                hasError: false,
              };
            }
            return new Promise(() => {});
          },
          async close() {},
        };
      }
      let first = true;
      return {
        async next() {
          if (first) {
            first = false;
            return {
              kind: 'page',
              revision: rev,
              tasks: JSON.parse(JSON.stringify(tasks)),
              nextCursor: null,
              counts: computeCounts(),
            };
          }
          return new Promise((resolve) => waiters.push(resolve));
        },
        async close() {
          for (const resolve of waiters.splice(0)) resolve(null);
        },
      };
    },
    control: async (method: string, input: any) => {
      if (method === 'testScheduleScript') {
        const req = input as AgentScheduleScriptTest;
        lastRpc.set(`control:testScheduleScript:${req.sessionId}`);
        return {
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: {
                kind: 'returned',
                result: {
                  kind: 'success',
                  value: {
                    ok: true,
                    triggered: true,
                    stdout: 'status=ready\ntrue',
                    stderr: '',
                    error: null,
                    durationMs: 42,
                  },
                },
              },
            },
          },
        };
      }
      if (method !== 'schedule') throw new Error(method);
      const change = input as AgentScheduleChange;
      let value: any;
      if (change.kind === 'trigger_now') {
        lastRpc.set(`trigger_now:${change.taskId}`);
        rev++;
        value = { kind: 'committed', taskId: change.taskId, revision: rev };
      } else if (change.kind === 'clear_finished') {
        const before = tasks.length;
        tasks = tasks.filter((t) => t.status !== 'completed' && t.status !== 'expired');
        const count = before - tasks.length;
        rev++;
        lastRpc.set(`clear_finished:${count}`);
        value = { kind: 'cleared', count, revision: rev };
        pushPage();
      } else if (change.kind === 'create') {
        rev++;
        const id = `t-new-${rev}`;
        const delivery =
          change.input.task.effect.kind === 'session'
            ? change.input.task.effect.delivery
            : change.input.task.effect.kind;
        lastRpc.set(
          `create:${change.input.task.title}:${delivery}:${change.input.task.effect.target.sessionId}`,
        );
        const targetSession =
          change.input.task.effect.target.sessionId === sessionRelease.id
            ? sessionRelease
            : sessionMain;
        const summary: AgentScheduledSummary = {
          id,
          revision: 1,
          title: change.input.task.title,
          sessionId: targetSession.id,
          sessionTitle: targetSession.title,
          workspacePath: targetSession.workspace.path,
          schedule:
            change.input.task.schedule.kind === 'calendar'
              ? {
                  kind: 'calendar',
                  recurrence: change.input.task.schedule.recurrence,
                  anchorAt: change.input.task.schedule.anchorAt,
                }
              : { kind: 'cron', expression: '0 9 * * *' },
          timezone: change.input.timezone,
          startsNewSession: change.input.task.effect.kind === 'agent_run',
          script: change.input.task.schedule.kind === 'script',
          approved: true,
          status: 'active',
          nextFireAt: Date.UTC(2026, 11, 4, 9, 0),
          lastFireAt: null,
          lastOutcome: null,
          fireCount: 0,
          createdAt: Date.now(),
          updatedAt: Date.now(),
          pendingFire: null,
          lastError: null,
        };
        tasks = [summary, ...tasks];
        details.set(id, {
          revision: 1,
          timezone: change.input.timezone,
          misfire: change.input.misfire,
          approved: true,
          pendingFire: null,
          task: {
            id,
            title: change.input.task.title,
            intent: { kind: 'text', body: change.input.task.intentBody },
            schedule: change.input.task.schedule,
            effect: change.input.task.effect,
            status: 'active',
            nextFireAt: Date.UTC(2026, 11, 4, 9, 0),
            lastFireAt: null,
            fireCount: 0,
            createdBy: { kind: 'user' },
            createdAt: Date.now(),
            updatedAt: Date.now(),
            runs: [],
            lastError: null,
          },
        });
        value = { kind: 'committed', taskId: id, revision: rev };
        pushPage();
      } else {
        rev++;
        value = { kind: 'committed', taskId: 'unknown', revision: rev };
      }
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value } },
          },
        },
      };
    },
  } as unknown as Host;

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, minHeight: 0 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, height: 28 }}>
          <SessionAutomationsBadge sessionId={sessionMain.id} open={() => {}} />
          <Button
            accessibilityLabel="Leave via sidebar"
            onPress={() => {
              if (leaveGuard) {
                leaveGuard(() => navLog.set('navigated:sidebar'));
              } else {
                navLog.set('navigated:sidebar');
              }
            }}
          >
            <Text>Leave via sidebar</Text>
          </Button>
          <Text id="get-calls">{`get-calls:${getCalls()}`}</Text>
          <Text id="nav-log">{navLog()}</Text>
        </View>
        <Automations
          selected={() => sessionMain.id}
          sessionFilter={() => null}
          clearSessionFilter={() => {}}
          browserHeader={() => ({
            navigationDocked: true,
            previewDocked: false,
            expanded: true,
            hidden: false,
            toggle() {},
          })}
          commands={() => {}}
          openConversation={() => {}}
          registerLeaveGuard={(guard) => {
            leaveGuard = guard;
          }}
        />
        <Text id="rpc-log" style={{ height: 18 }}>
          {lastRpc()}
        </Text>
      </View>
    </HostProvider>
  );
});
