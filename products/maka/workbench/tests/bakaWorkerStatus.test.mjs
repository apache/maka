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
import { activeWorkers } from '../app/bakaTranscriptCore.ts';
import { trackWorkerProgress } from '../app/workerProgress.ts';
import {
  buildWorkerGridRows,
  DEFAULT_VISIBLE_WORKER_PILLS,
  hasWorkerReferenceInDraft,
  insertWorkerReferenceDraft,
  parseWorkerPillTitle,
  shownWorkers,
  stripWorkerPillMarkdown,
  workerGridColumns,
  workerLabel,
  workerPillStatus,
  workerReferenceToken,
  workerStatus,
} from '../app/bakaWorkerStatus.ts';

function makeWorker(overrides = {}) {
  return {
    id: 'worker-1',
    title: 'PR #7688 修复：调整药丸动效',
    activity: 'working',
    progress: { kind: 'thinking' },
    ...overrides,
  };
}

const mockTr = (template, vars) => {
  if (!vars) return template;
  return template.replace(/\{(\w+)\}/g, (_, key) => String(vars[key] ?? ''));
};

test('parseWorkerPillTitle extracts ASCII and full-width prefixes without character-count truncation', () => {
  assert.deepEqual(parseWorkerPillTitle('  Fix   auth:   handle\n  token refresh  '), {
    shortLabel: 'Fix auth',
    detail: 'Fix auth: handle token refresh',
    hasPrefix: true,
  });

  assert.deepEqual(parseWorkerPillTitle('PR #7688 修复：调整药丸动效'), {
    shortLabel: 'PR #7688 修复',
    detail: 'PR #7688 修复：调整药丸动效',
    hasPrefix: true,
  });

  assert.deepEqual(parseWorkerPillTitle('   '), {
    shortLabel: '',
    detail: '',
    hasPrefix: false,
  });

  assert.deepEqual(parseWorkerPillTitle('12：30 开会'), {
    shortLabel: '12：30 开会',
    detail: '12：30 开会',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('12: 30 开会'), {
    shortLabel: '12: 30 开会',
    detail: '12: 30 开会',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('12:30 开会'), {
    shortLabel: '12:30 开会',
    detail: '12:30 开会',
    hasPrefix: false,
  });

  assert.deepEqual(parseWorkerPillTitle('https://example.com: 8080'), {
    shortLabel: 'https://example.com: 8080',
    detail: 'https://example.com: 8080',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('https://example.com：检查文档'), {
    shortLabel: 'https://example.com：检查文档',
    detail: 'https://example.com：检查文档',
    hasPrefix: false,
  });

  assert.deepEqual(parseWorkerPillTitle('C: drive check'), {
    shortLabel: 'C: drive check',
    detail: 'C: drive check',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('C：文档整理'), {
    shortLabel: 'C：文档整理',
    detail: 'C：文档整理',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('C:\\Users\\demo\\file.ts'), {
    shortLabel: 'C:\\Users\\demo\\file.ts',
    detail: 'C:\\Users\\demo\\file.ts',
    hasPrefix: false,
  });

  assert.deepEqual(parseWorkerPillTitle('std::vector::push_back'), {
    shortLabel: 'std::vector::push_back',
    detail: 'std::vector::push_back',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('foo:: bar'), {
    shortLabel: 'foo:: bar',
    detail: 'foo:: bar',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('std::vector: fix compile error'), {
    shortLabel: 'std::vector',
    detail: 'std::vector: fix compile error',
    hasPrefix: true,
  });

  assert.deepEqual(parseWorkerPillTitle('发布检查：'), {
    shortLabel: '发布检查：',
    detail: '发布检查：',
    hasPrefix: false,
  });

  // Long labels and prefixes stay intact; visual ellipsis is left to layout.
  assert.deepEqual(
    parseWorkerPillTitle('Investigate authentication token refresh regression in staging'),
    {
      shortLabel: 'Investigate authentication token refresh regression in staging',
      detail: 'Investigate authentication token refresh regression in staging',
      hasPrefix: false,
    },
  );
  assert.deepEqual(
    parseWorkerPillTitle('Authentication token refresh cleanup: audit all edge cases'),
    {
      shortLabel: 'Authentication token refresh cleanup',
      detail: 'Authentication token refresh cleanup: audit all edge cases',
      hasPrefix: true,
    },
  );
});

test('workerStatus, workerLabel, and shownWorkers format activities and visible cap', () => {
  assert.equal(workerStatus(makeWorker({ activity: 'completed' }), mockTr), 'Completed');
  assert.equal(workerStatus(makeWorker({ activity: 'failed' }), mockTr), 'Failed');
  assert.equal(workerStatus(makeWorker({ activity: 'cancelled' }), mockTr), 'Run cancelled');
  assert.equal(workerStatus(makeWorker({ activity: 'retrying' }), mockTr), 'Waiting to retry');
  assert.equal(
    workerStatus(makeWorker({ activity: 'awaitingAccess' }), mockTr),
    'Waiting for access to be restored',
  );
  assert.equal(workerStatus(makeWorker({ activity: 'blocked' }), mockTr), 'Worker blocked');
  assert.equal(
    workerStatus(makeWorker({ activity: 'waiting', progress: { kind: 'approval' } }), mockTr),
    'Waiting for approval',
  );
  assert.equal(
    workerStatus(makeWorker({ activity: 'waiting', progress: { kind: 'question' } }), mockTr),
    'Awaiting reply',
  );
  assert.equal(
    workerStatus(
      makeWorker({ activity: 'working', progress: { kind: 'command', detail: 'test' } }),
      mockTr,
    ),
    'Running tests',
  );
  assert.equal(
    workerStatus(
      makeWorker({ activity: 'working', progress: { kind: 'edit', detail: 'App.tsx' } }),
      mockTr,
    ),
    'Editing App.tsx',
  );
  assert.equal(
    workerStatus(
      makeWorker({
        activity: 'working',
        progress: { kind: 'summary', detail: '我会从 `e94fc3dc` 取最新 **日志**' },
      }),
      mockTr,
    ),
    '我会从 e94fc3dc 取最新 日志',
  );
  assert.equal(
    stripWorkerPillMarkdown('### 检查 [PR #12](https://example.com) 的 `ads_sync` 与 *状态*'),
    '检查 PR #12 的 ads_sync 与 状态',
  );
  assert.equal(stripWorkerPillMarkdown('我会从 `e94fc3dc'), '我会从 e94fc3dc');
  assert.equal(stripWorkerPillMarkdown('正在检查 __init__.py 文件'), '正在检查 __init__.py 文件');
  assert.equal(stripWorkerPillMarkdown('正在检查 `__init__.py` 文件'), '正在检查 __init__.py 文件');
  assert.equal(
    stripWorkerPillMarkdown('定位 my__var__x 与 foo_bar_baz'),
    '定位 my__var__x 与 foo_bar_baz',
  );
  assert.equal(stripWorkerPillMarkdown('计算 a * b * c 的结果'), '计算 a * b * c 的结果');
  assert.equal(
    stripWorkerPillMarkdown('保留 `__keep__` 与 `**raw**`，但清理 __强调__ 与 _斜体_'),
    '保留 __keep__ 与 **raw**，但清理 强调 与 斜体',
  );
  assert.equal(
    workerStatus(
      makeWorker({ activity: 'working', progress: { kind: 'summary', detail: '``' } }),
      mockTr,
    ),
    'Worker running',
  );

  assert.equal(
    workerLabel(makeWorker({ title: '  Deploy  ', progress: { kind: 'thinking' } }), mockTr),
    'Deploy · Worker thinking',
  );
  assert.equal(
    workerLabel(makeWorker({ title: 'Worker thinking', progress: { kind: 'thinking' } }), mockTr),
    'Worker thinking',
  );
  assert.equal(
    workerLabel(makeWorker({ title: '   ', progress: { kind: 'thinking' } }), mockTr),
    'Worker thinking',
  );

  const many = Array.from({ length: DEFAULT_VISIBLE_WORKER_PILLS + 2 }, (_, idx) =>
    makeWorker({ id: `w-${idx}` }),
  );
  assert.equal(shownWorkers(many, false).length, DEFAULT_VISIBLE_WORKER_PILLS);
  assert.equal(shownWorkers(many, true).length, many.length);
});

test('insertWorkerReferenceDraft preserves untruncated short labels and deduplicates by worker id', () => {
  const worker = makeWorker({ id: 'sess_42', title: '🚀 发布检查：核对 changelog' });
  const expectedToken = workerReferenceToken(worker);
  assert.equal(expectedToken, '[@🚀 发布检查](maka://session/sess_42)');

  const longTitleWorker = makeWorker({
    id: 'sess_43',
    title: 'Authentication token refresh cleanup: audit all edge cases',
  });
  assert.equal(
    workerReferenceToken(longTitleWorker),
    '[@Authentication token refresh cleanup](maka://session/sess_43)',
  );

  const longUnprefixedWorker = makeWorker({
    id: 'sess_44',
    title: 'Investigate authentication token refresh regression in staging',
  });
  assert.equal(
    workerReferenceToken(longUnprefixedWorker),
    '[@Investigate authentication token refresh regression in staging](maka://session/sess_44)',
  );

  assert.deepEqual(insertWorkerReferenceDraft('', worker), {
    next: `${expectedToken} `,
    inserted: true,
  });
  assert.deepEqual(insertWorkerReferenceDraft('Check ', worker), {
    next: `Check ${expectedToken} `,
    inserted: true,
  });
  assert.deepEqual(insertWorkerReferenceDraft('Check', worker), {
    next: `Check ${expectedToken} `,
    inserted: true,
  });

  const existing = `Please review ${expectedToken} now`;
  assert.equal(hasWorkerReferenceInDraft(existing, worker.id), true);
  assert.deepEqual(insertWorkerReferenceDraft(existing, worker), {
    next: existing,
    inserted: false,
  });
});

test('worker details follow live runs and ignore late receipts after replacement or dismissal', async (t) => {
  const session = { id: 'child', title: 'Build', parentSessionId: 'baka', archived: false };
  const run = { sessionId: session.id, runId: 'a', seq: 1, kind: 'command', detail: 'test' };
  let live;
  let receipts;
  const tracker = trackWorkerProgress(
    async ({ runId }) => ({
      kind: 'found',
      execution: { state: { kind: runId === 'a' ? 'failed' : 'completed' } },
    }),
    (rows) => (live = rows),
    (rows) => (receipts = rows),
  );
  t.after(() => tracker.reset());
  const label = (activity) => {
    const [row] = activeWorkers([{ ...session, activity }], 'baka', live, receipts);
    return row && workerStatus(row, mockTr);
  };
  const remove = () => tracker.accept({ snapshot: false, upsert: [], remove: [session.id] });
  tracker.accept({ snapshot: true, upsert: [run], remove: [] });
  assert.equal(label('working'), 'Running tests');
  remove();
  tracker.accept({
    snapshot: false,
    upsert: [{ ...run, runId: 'b', seq: 2, kind: 'approval' }],
    remove: [],
  });
  await Promise.resolve();
  assert.equal(label('waiting'), 'Waiting for approval');
  assert.equal(label('idle'), undefined);
  remove();
  await Promise.resolve();
  assert.equal(label('idle'), 'Completed');
  tracker.accept({ snapshot: true, upsert: [run], remove: [] });
  remove();
  tracker.reset();
  await Promise.resolve();
  assert.equal(label('idle'), undefined);
});

test('workerPillStatus keeps pills on fixed short statuses while workerStatus retains detailed tooltip text', () => {
  assert.equal(
    workerPillStatus(makeWorker({ activity: 'working', progress: { kind: 'thinking' } }), mockTr),
    'Worker thinking',
  );
  for (const progress of [
    undefined,
    { kind: 'generating' },
    { kind: 'command', detail: 'test' },
    { kind: 'command', detail: 'build' },
    { kind: 'tool', detail: 'Shell' },
    { kind: 'edit', detail: 'products/maka/workbench/app/BakaWorkerPills.tsx' },
    { kind: 'read', detail: 'products/maka/workbench/tests/baka_choice_pill.rs' },
    { kind: 'summary', detail: '我会从 `e94fc3dc` 取最新 **日志** 并核对所有回归测试' },
  ]) {
    assert.equal(
      workerPillStatus(makeWorker({ activity: 'working', progress }), mockTr),
      'Worker running',
    );
  }
  assert.equal(
    workerStatus(
      makeWorker({
        activity: 'working',
        progress: { kind: 'edit', detail: 'products/maka/workbench/app/BakaWorkerPills.tsx' },
      }),
      mockTr,
    ),
    'Editing products/maka/workbench/app/BakaWorkerPills.tsx',
  );
  for (const worker of [
    makeWorker({ activity: 'waiting', progress: { kind: 'approval' } }),
    makeWorker({ activity: 'waiting', progress: { kind: 'form' } }),
    makeWorker({ activity: 'waiting', progress: { kind: 'permission' } }),
    makeWorker({ activity: 'waiting', progress: { kind: 'question' } }),
    makeWorker({ activity: 'waiting', progress: undefined }),
    makeWorker({ activity: 'retrying' }),
    makeWorker({ activity: 'awaitingAccess' }),
  ]) {
    assert.equal(workerPillStatus(worker, mockTr), 'Waiting');
  }
  assert.equal(workerPillStatus(makeWorker({ activity: 'completed' }), mockTr), 'Completed');
  assert.equal(workerPillStatus(makeWorker({ activity: 'failed' }), mockTr), 'Failed');
  assert.equal(workerPillStatus(makeWorker({ activity: 'cancelled' }), mockTr), 'Run cancelled');
  assert.equal(workerPillStatus(makeWorker({ activity: 'blocked' }), mockTr), 'Worker blocked');
});

test('workerGridColumns and buildWorkerGridRows compute fixed column counts and spacer-aligned rows', () => {
  assert.equal(workerGridColumns(0, 'desktop'), 3);
  assert.equal(workerGridColumns(720, 'desktop'), 3);
  assert.equal(workerGridColumns(560, 'desktop'), 3);
  assert.equal(workerGridColumns(420, 'desktop'), 2);
  assert.equal(workerGridColumns(320, 'desktop'), 2);
  assert.equal(workerGridColumns(280, 'desktop'), 1);
  assert.equal(workerGridColumns(0, 'phone'), 2);
  assert.equal(workerGridColumns(375, 'phone'), 2);
  assert.equal(workerGridColumns(280, 'phone'), 1);
  assert.equal(workerGridColumns(720, 'terminal'), 3);

  const makeList = (n) => Array.from({ length: n }, (_, i) => makeWorker({ id: 'w-' + (i + 1) }));
  const oneRow = buildWorkerGridRows(makeList(1), 3, false);
  assert.equal(oneRow.length, 1);
  assert.deepEqual(
    oneRow[0].slots.map((s) => s.kind),
    ['worker', 'spacer', 'spacer'],
  );

  const fiveRows = buildWorkerGridRows(makeList(5), 3, false);
  assert.equal(fiveRows.length, 2);
  assert.deepEqual(
    fiveRows[0].slots.map((s) => s.kind),
    ['worker', 'worker', 'worker'],
  );
  assert.deepEqual(
    fiveRows[1].slots.map((s) => s.kind),
    ['worker', 'worker', 'spacer'],
  );

  const collapsedSeven = buildWorkerGridRows(makeList(6), 3, true);
  assert.equal(collapsedSeven.length, 3);
  assert.deepEqual(
    collapsedSeven[2].slots.map((s) => s.kind),
    ['toggle', 'spacer', 'spacer'],
  );

  const expandedSeven = buildWorkerGridRows(makeList(7), 3, true);
  assert.equal(expandedSeven.length, 3);
  assert.deepEqual(
    expandedSeven[2].slots.map((s) => s.kind),
    ['worker', 'toggle', 'spacer'],
  );
});
