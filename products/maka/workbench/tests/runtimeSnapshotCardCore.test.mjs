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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  extractRuntimeSnapshotError,
  formatCompactNumber,
  formatEmptySnapshotText,
  formatGoalMeta,
  formatRuntimeSnapshotHeaderSummary,
  formatRuntimeSnapshotSections,
  goalStatusBadge,
  parseRuntimeSnapshotCounts,
  parseRuntimeSnapshotResult,
  primaryWorkDetail,
  resolveToolPresentation,
  runtimeSnapshotKey,
  taskItemStatus,
  taskStatusBadge,
  workItemStatus,
} from '../app/runtimeSnapshotCardCore.ts';

const labels = {
  empty: 'No active items',
  needsYou: (count) => (count === 1 ? '1 needs you' : `${count} need you`),
  inProgress: (count) => `${count} in progress`,
  done: (count) => `${count} done`,
  tasks: (count) => (count === 1 ? '1 task' : `${count} tasks`),
  choices: (count) => (count === 1 ? '1 choice' : `${count} choices`),
  automations: (count) => (count === 1 ? '1 automation' : `${count} automations`),
  discovery: (count) => (count === 1 ? '1 discovery' : `${count} discoveries`),
  activeGoal: '1 goal',
  todos: (count) => (count === 1 ? '1 todo' : `${count} todos`),
  sectionTasks: 'Tasks',
  sectionChoices: 'Open choices',
  sectionAutomations: 'Automations',
  sectionDiscovery: 'Proactive discovery',
  sectionGoal: 'Goal',
  sectionTodos: 'Checklist',
  sectionNote: 'Details',
  statusBlocked: 'Blocked',
  statusFailed: 'Failed',
  statusProposed: 'Proposed',
  statusNeedsYou: 'Needs you',
  statusInProgress: 'In progress',
  statusDone: 'Done',
  statusActive: 'Active',
  statusPaused: 'Paused',
  statusPendingRun: 'Pending run',
  statusInvestigating: 'Investigating',
  statusDelivering: 'Delivering',
  statusStopping: 'Stopping',
  statusRecentlyDelivered: 'Recently delivered',
  statusRecentlyChecked: 'Recently checked',
  goalArmed: 'Ready to start',
  goalActive: 'Working',
  goalPaused: 'Paused',
  goalBlocked: 'Needs attention',
  goalBudgetReached: 'Budget reached',
  goalAchieved: 'Achieved',
  goalCancelled: 'Cancelled',
  goalOmitted: 'Active goal omitted under snapshot budget',
  usageIncomplete: 'Usage incomplete',
  multiSelect: 'Multiple choice',
  options: (count) => (count === 1 ? '1 option' : `${count} options`),
  members: (count) => (count === 1 ? '1 conversation' : `${count} conversations`),
  iterations: (count) => (count === 1 ? '1 iteration' : `${count} iterations`),
  tokensUsed: (used, budget) => `${used} / ${budget} tokens`,
  tokensConsumed: (used) => `${used} tokens`,
  completedTodos: (count) => (count === 1 ? '1 completed todo' : `${count} completed todos`),
  omitted: (count) => `+${count} more`,
  budgetTruncatedNote: 'Trimmed to fit snapshot budget',
  truncatedNote: 'Showing top priority items',
};

test('parses full GetRuntimeSnapshot payload and formats header summary in priority order', () => {
  const payload = {
    schemaVersion: 1,
    capturedAtMs: 1798167138654,
    sessionId: 'baka-root',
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
        done: 4,
        returned: 3,
        omitted: 0,
      },
      openChoices: { total: 1, returned: 1, omitted: 0 },
      schedules: {
        total: 2,
        active: 2,
        failed: 1,
        recentlyDelivered: 0,
        paused: 0,
        returned: 2,
        omitted: 0,
      },
      discovery: {
        total: 2,
        active: 2,
        investigating: 1,
        failed: 0,
        recentlyDelivered: 0,
        paused: 0,
        returned: 1,
        omitted: 1,
      },
      hasActiveGoal: true,
      todos: { total: 4, completed: 2, inProgress: 1, pending: 1, returned: 2, omitted: 0 },
    },
    workItems: [
      {
        id: 'w-blocked',
        title: 'Release v2.4 deployment',
        bucket: 'needs_you',
        statusOverride: 'blocked',
        memberCount: 2,
        members: [
          {
            waiting: true,
            failed: false,
            progress: { kind: 'approval', detail: 'Waiting for production push approval' },
          },
        ],
        openChoiceIds: ['c-1'],
      },
      {
        id: 'w-failed',
        title: 'Nightly index compaction',
        bucket: 'needs_you',
        memberCount: 1,
        members: [
          {
            waiting: false,
            failed: true,
            preview: 'SQLITE_BUSY on mirror write',
          },
        ],
        openChoiceIds: [],
      },
      {
        id: 'w-run',
        title: 'PR review sweep',
        bucket: 'in_progress',
        memberCount: 1,
        members: [
          {
            waiting: false,
            failed: false,
            progress: { kind: 'read', detail: 'Reading ToolCard.tsx' },
          },
        ],
        openChoiceIds: [],
      },
    ],
    openChoices: [
      {
        id: 'c-1',
        prompt: 'Approve staging to production promotion?',
        mode: 'single',
        optionCount: 3,
      },
    ],
    schedules: [
      {
        id: 'sch-1',
        title: 'Hourly health check',
        status: 'active',
        errored: true,
        pendingFire: false,
        recentlyDelivered: false,
        lastOutcome: 'failed',
        lastError: 'Gateway returned 502',
      },
      {
        id: 'sch-2',
        title: 'Daily digest',
        status: 'active',
        errored: false,
        pendingFire: false,
        recentlyDelivered: true,
        lastOutcome: 'ok',
      },
    ],
    discovery: [
      {
        id: 'disc-1',
        title: 'Dependency security scan',
        status: 'active',
        errored: false,
        pendingFire: false,
        recentlyDelivered: false,
        activePhase: 'investigating',
      },
    ],
    goal: {
      status: 'active',
      objective: 'Keep CI green across release branches',
      iterations: 3,
      tokenBudget: 120000,
      consumedTokens: 18500,
      usageIncomplete: false,
      elapsedSeconds: 420,
      note: 'Two checks remaining',
    },
    todos: [
      { status: 'in_progress', content: 'Verify desktop light and dark contrast' },
      { status: 'pending', content: 'Run full i18n check' },
    ],
  };

  const parsed = parseRuntimeSnapshotResult(payload);
  assert.ok(parsed);
  assert.equal(parsed.isEmpty, false);
  assert.equal(parsed.truncated, true);
  assert.equal(workItemStatus(parsed.workItems[0]), 'blocked');
  assert.equal(workItemStatus(parsed.workItems[1]), 'failed');
  assert.equal(workItemStatus(parsed.workItems[2]), 'in_progress');
  assert.equal(primaryWorkDetail(parsed.workItems[0]), 'Waiting for production push approval');
  assert.equal(primaryWorkDetail(parsed.workItems[1]), 'SQLITE_BUSY on mirror write');
  assert.equal(taskItemStatus(parsed.schedules[0]), 'failed');
  assert.equal(taskItemStatus(parsed.schedules[1]), 'recently_delivered');
  assert.equal(taskItemStatus(parsed.discovery[0]), 'investigating');

  const summary = formatRuntimeSnapshotHeaderSummary(parsed.counts, labels);
  assert.equal(
    summary,
    '2 need you · 1 in progress · 1 choice · 2 automations · 2 discoveries · 1 goal · 2 todos',
  );

  const countsOnly = parseRuntimeSnapshotCounts(payload.counts);
  assert.ok(countsOnly);
  assert.equal(formatRuntimeSnapshotHeaderSummary(countsOnly, labels), summary);

  const sections = formatRuntimeSnapshotSections(parsed, labels);
  assert.deepEqual(
    sections.map((s) => s.label),
    ['Tasks', 'Open choices', 'Automations', 'Proactive discovery', 'Goal', 'Checklist', 'Details'],
  );
  assert.equal(sections[0].tone, 'error');
  assert.match(sections[0].text, /\[Blocked\] Release v2\.4 deployment/);
  assert.match(sections[2].text, /Gateway returned 502/);
  assert.match(sections[4].text, /18\.5k \/ 120k tokens/);
});

test('open choices classify a needs_you item as blocked ahead of failed members', () => {
  const item = {
    id: 'w-choice-and-fail',
    title: 'Deploy with pending confirmation',
    bucket: 'needs_you',
    memberCount: 1,
    members: [{ waiting: false, failed: true, detail: 'Sub-step failed' }],
    openChoiceIds: ['choice-9'],
  };
  assert.equal(workItemStatus(item), 'blocked');
});

test('goal with usageIncomplete renders lower-bound prefix and incomplete label', () => {
  const goal = {
    status: 'active',
    objective: 'Run long benchmark',
    iterations: 4,
    tokenBudget: 100000,
    consumedTokens: 25000,
    usageIncomplete: true,
    elapsedSeconds: 0,
  };
  assert.equal(
    formatGoalMeta(goal, labels),
    '4 iterations · ≥25k / 100k tokens · Usage incomplete',
  );
  const noBudget = { ...goal, tokenBudget: undefined, consumedTokens: 0 };
  assert.equal(formatGoalMeta(noBudget, labels), '4 iterations · ≥0 tokens · Usage incomplete');
});

test('handles empty snapshot and completed-only todos as a single line', () => {
  const emptyPayload = {
    isEmpty: true,
    counts: {
      workItems: { total: 0, needsYou: 0, inProgress: 0, recentlyDone: 0, returned: 0, omitted: 0 },
      openChoices: { total: 0, returned: 0, omitted: 0 },
      schedules: { total: 0, failed: 0, returned: 0, omitted: 0 },
      discovery: { total: 0, failed: 0, returned: 0, omitted: 0 },
      hasActiveGoal: false,
      todos: { total: 3, completed: 3, inProgress: 0, pending: 0, returned: 0, omitted: 0 },
    },
    workItems: [],
    openChoices: [],
    schedules: [],
    discovery: [],
    todos: [],
  };

  const parsed = parseRuntimeSnapshotResult(emptyPayload);
  assert.ok(parsed);
  assert.equal(parsed.isEmpty, true);
  assert.equal(formatRuntimeSnapshotHeaderSummary(parsed.counts, labels), 'No active items');
  assert.equal(formatEmptySnapshotText(3, labels), 'No active items · 3 completed todos');
  assert.equal(formatEmptySnapshotText(0, labels), 'No active items');

  const sections = formatRuntimeSnapshotSections(parsed, labels);
  assert.equal(sections.length, 1);
  assert.equal(sections[0].text, 'No active items · 3 completed todos');
});

test('partial counts missing total never misreport No active items', () => {
  const counts = parseRuntimeSnapshotCounts({ workItems: { needsYou: 2 } });
  assert.ok(counts);
  assert.equal(counts.workItems.total, 2);
  assert.equal(formatRuntimeSnapshotHeaderSummary(counts, labels), '2 need you');

  const full = parseRuntimeSnapshotResult({ counts: { workItems: { needsYou: 2 } } });
  assert.ok(full);
  assert.equal(full.isEmpty, false);
  assert.equal(full.counts.workItems.total, 2);
});

test('handles budget-truncated snapshot with omitted goal and partial legacy fields', () => {
  const partialPayload = {
    kind: 'completed',
    value: {
      budgetTruncated: true,
      counts: {
        workItems: {
          total: 10,
          needsYou: 3,
          inProgress: 4,
          recentlyDone: 3,
          returned: 2,
          omitted: 8,
        },
        hasActiveGoal: true,
        goalOmitted: true,
      },
      workItems: [
        { id: 'w-1', title: 'Top task', bucket: 'needs_you', statusOverride: 'proposed' },
        { id: 'w-2', title: 'Finished build', bucket: 'done' },
      ],
    },
  };

  const parsed = parseRuntimeSnapshotResult(partialPayload);
  assert.ok(parsed);
  assert.equal(parsed.isEmpty, false);
  assert.equal(parsed.truncated, true);
  assert.equal(parsed.budgetTruncated, true);
  assert.equal(parsed.goal, null);
  assert.equal(parsed.counts.hasActiveGoal, true);
  assert.equal(parsed.counts.goalOmitted, true);
  assert.equal(workItemStatus(parsed.workItems[0]), 'proposed');
  assert.equal(workItemStatus(parsed.workItems[1]), 'done');

  const summary = formatRuntimeSnapshotHeaderSummary(parsed.counts, labels);
  assert.equal(summary, '3 need you · 4 in progress · 3 done · 1 goal');

  const sections = formatRuntimeSnapshotSections(parsed, labels);
  assert.ok(sections.some((s) => s.label === 'Tasks' && s.text.includes('+8 more')));
  assert.ok(
    sections.some(
      (s) => s.label === 'Goal' && s.text === 'Active goal omitted under snapshot budget',
    ),
  );
  assert.ok(
    sections.some((s) => s.label === 'Details' && s.text === 'Trimmed to fit snapshot budget'),
  );
});

test('preserves error diagnostics, rejects unrelated JSON, and resolves legacy presentation', () => {
  assert.equal(
    parseRuntimeSnapshotResult({ kind: 'failed', message: 'GetRuntimeSnapshot call cancelled' }),
    null,
  );
  assert.equal(
    extractRuntimeSnapshotError({ kind: 'failed', message: 'GetRuntimeSnapshot call cancelled' }),
    'GetRuntimeSnapshot call cancelled',
  );
  assert.equal(
    extractRuntimeSnapshotError({ kind: 'failure', diagnostic: 'baka session required' }),
    'baka session required',
  );
  assert.equal(
    extractRuntimeSnapshotError({
      receipt: {
        kind: 'recorded',
        outcome: { kind: 'returned', result: { kind: 'failure', diagnostic: 'snapshot denied' } },
      },
    }),
    'snapshot denied',
  );
  assert.equal(extractRuntimeSnapshotError('snapshot timed out'), 'snapshot timed out');
  assert.equal(parseRuntimeSnapshotResult({ hello: 'world' }), null);
  assert.equal(parseRuntimeSnapshotCounts({ hello: 'world' }), null);
  assert.equal(
    resolveToolPresentation({ name: 'GetRuntimeSnapshot', presentation: null }),
    runtimeSnapshotKey,
  );
  assert.equal(formatCompactNumber(850), '850');
  assert.equal(formatCompactNumber(18500), '18.5k');
  assert.equal(formatCompactNumber(125000), '125k');
  assert.equal(formatCompactNumber(1500000), '1.5M');
  assert.equal(formatCompactNumber(14999, 'floor'), '14.9k');
  assert.equal(formatCompactNumber(1499999, 'floor'), '1.4M');
});

test('active Discovery retry phase and pending run take precedence over prior failure while keeping lastError', () => {
  const retryingInvestigating = {
    id: 'disc-retry-1',
    title: 'API drift watch',
    status: 'active',
    errored: true,
    pendingFire: true,
    recentlyDelivered: false,
    activePhase: 'investigating',
    lastOutcome: 'failed',
    lastError: 'Previous run timed out',
  };
  const retryingDelivering = { ...retryingInvestigating, activePhase: 'delivering' };
  const queuedRetry = { ...retryingInvestigating, activePhase: undefined };
  const settledFailure = { ...retryingInvestigating, activePhase: undefined, pendingFire: false };

  assert.equal(taskItemStatus(retryingInvestigating), 'investigating');
  assert.equal(taskItemStatus(retryingDelivering), 'delivering');
  assert.equal(taskItemStatus(queuedRetry), 'pending');
  assert.equal(taskItemStatus(settledFailure), 'failed');

  const snapshot = parseRuntimeSnapshotResult({
    isEmpty: false,
    discovery: [retryingInvestigating],
  });
  assert.ok(snapshot);
  const sections = formatRuntimeSnapshotSections(snapshot, labels);
  assert.equal(sections[0].text, '[Investigating] API drift watch: Previous run timed out');
});

test('silent Discovery Ok check renders Recently checked instead of Recently delivered', () => {
  const task = {
    id: 'disc-quiet',
    title: 'Quiet release watch',
    status: 'active',
    errored: false,
    pendingFire: false,
    recentlyDelivered: true,
    lastOutcome: 'ok',
  };
  assert.equal(taskStatusBadge(taskItemStatus(task), labels, 'discovery').text, 'Recently checked');
  assert.equal(
    taskStatusBadge(taskItemStatus(task), labels, 'schedules').text,
    'Recently delivered',
  );

  const snapshot = parseRuntimeSnapshotResult({
    isEmpty: false,
    schedules: [{ ...task, id: 'sch-ok', title: 'Daily digest' }],
    discovery: [task],
  });
  assert.ok(snapshot);
  const sections = formatRuntimeSnapshotSections(snapshot, labels);
  assert.match(sections[0].text, /\[Recently delivered\] Daily digest/);
  assert.match(sections[1].text, /\[Recently checked\] Quiet release watch/);
});

test('budget_limited goal distinguishes incomplete accounting from confirmed exhaustion and floors lower bound', () => {
  const inexactGoal = {
    status: 'budget_limited',
    objective: 'Audit release branch',
    iterations: 2,
    tokenBudget: 100000,
    consumedTokens: 100,
    usageIncomplete: true,
    elapsedSeconds: 0,
  };
  assert.equal(goalStatusBadge(inexactGoal, labels).text, 'Usage incomplete');
  assert.equal(formatGoalMeta(inexactGoal, labels), '2 iterations · ≥100 / 100k tokens');

  const justBelowBudget = {
    ...inexactGoal,
    consumedTokens: 14999,
    tokenBudget: 15000,
  };
  assert.equal(goalStatusBadge(justBelowBudget, labels).text, 'Usage incomplete');
  assert.equal(formatGoalMeta(justBelowBudget, labels), '2 iterations · ≥14.9k / 15k tokens');

  const exhaustedExact = {
    ...inexactGoal,
    usageIncomplete: false,
    consumedTokens: 100000,
  };
  assert.equal(goalStatusBadge(exhaustedExact, labels).text, 'Budget reached');

  const exhaustedWithIncomplete = {
    ...inexactGoal,
    usageIncomplete: true,
    consumedTokens: 100000,
  };
  assert.equal(goalStatusBadge(exhaustedWithIncomplete, labels).text, 'Budget reached');
  assert.equal(
    formatGoalMeta(exhaustedWithIncomplete, labels),
    '2 iterations · ≥100k / 100k tokens · Usage incomplete',
  );
});

test('legacy GetRuntimeSnapshot name fallback only applies to native calls, not executor or imported', () => {
  assert.equal(
    resolveToolPresentation({ name: 'GetRuntimeSnapshot', origin: 'provider', presentation: null }),
    runtimeSnapshotKey,
  );
  assert.equal(
    resolveToolPresentation({
      name: 'GetRuntimeSnapshot',
      origin: 'code_mode',
      presentation: null,
    }),
    runtimeSnapshotKey,
  );
  assert.equal(
    resolveToolPresentation({ name: 'GetRuntimeSnapshot', origin: 'host_sdk', presentation: null }),
    runtimeSnapshotKey,
  );
  assert.equal(
    resolveToolPresentation({ name: 'GetRuntimeSnapshot', origin: 'executor', presentation: null }),
    null,
  );
  assert.equal(
    resolveToolPresentation({ name: 'GetRuntimeSnapshot', origin: 'imported', presentation: null }),
    null,
  );
  assert.equal(
    resolveToolPresentation({ name: 'GetRuntimeSnapshot', source: 'executor', presentation: null }),
    null,
  );
  assert.equal(
    resolveToolPresentation({
      name: 'GetRuntimeSnapshot',
      origin: 'executor',
      presentation: runtimeSnapshotKey,
    }),
    runtimeSnapshotKey,
  );
});
