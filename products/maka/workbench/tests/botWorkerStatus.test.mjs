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
  createWorkerPillDragController,
  DEFAULT_VISIBLE_WORKER_PILLS,
  formatWorkerPillStatus,
  hasWorkerReferenceInDraft,
  insertWorkerReferenceDraft,
  isPointInComposerDropBounds,
  parseWorkerPillTitle,
  shownWorkers,
  workerLabel,
  workerReferenceToken,
  workerStatus,
} from '../app/botWorkerStatus.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function flushMicrotasks() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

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

test('parseWorkerPillTitle extracts ASCII and full-width prefixes while guarding edge cases', () => {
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

  assert.deepEqual(parseWorkerPillTitle('https://example.com: 8080', 40), {
    shortLabel: 'https://example.com: 8080',
    detail: 'https://example.com: 8080',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('https://example.com：检查文档', 40), {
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
  assert.deepEqual(parseWorkerPillTitle('C:\\Users\\demo\\file.ts', 40), {
    shortLabel: 'C:\\Users\\demo\\file.ts',
    detail: 'C:\\Users\\demo\\file.ts',
    hasPrefix: false,
  });

  assert.deepEqual(parseWorkerPillTitle('std::vector::push_back', 40), {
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

  assert.deepEqual(parseWorkerPillTitle('👨‍👩‍👧‍👦🚀🔥✨🎉🎯', 4), {
    shortLabel: '👨‍👩‍👧‍👦🚀🔥…',
    detail: '👨‍👩‍👧‍👦🚀🔥✨🎉🎯',
    hasPrefix: false,
  });
  assert.deepEqual(parseWorkerPillTitle('👨‍👩‍👧‍👦🚀🔥✨🎉: deploy checks', 4), {
    shortLabel: '👨‍👩‍👧‍👦🚀🔥…',
    detail: '👨‍👩‍👧‍👦🚀🔥✨🎉: deploy checks',
    hasPrefix: true,
  });
});

test('formatWorkerPillStatus normalizes whitespace and truncates by grapheme clusters', () => {
  assert.equal(formatWorkerPillStatus('   \n\t  '), '');
  assert.equal(formatWorkerPillStatus('  Running   tests  '), 'Running tests');
  assert.equal(formatWorkerPillStatus('👨‍👩‍👧‍👦🚀🔥✨🎉🎯', 4), '👨‍👩‍👧‍👦🚀🔥…');
  assert.equal(formatWorkerPillStatus('Editing very-long-file-name.tsx', 12), 'Editing ver…');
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

test('insertWorkerReferenceDraft inserts parsed token cleanly and deduplicates by worker id', () => {
  const worker = makeWorker({ id: 'sess_42', title: '🚀 发布检查：核对 changelog' });
  const expectedToken = workerReferenceToken(worker);
  assert.equal(expectedToken, '[@🚀 发布检查](maka://session/sess_42)');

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

test('isPointInComposerDropBounds honors bounds and hit slop', () => {
  const bounds = { x: 100, y: 200, width: 300, height: 80 };
  assert.equal(isPointInComposerDropBounds({ pageX: 250, pageY: 240 }, bounds), true);
  assert.equal(isPointInComposerDropBounds({ pageX: 92, pageY: 288 }, bounds), true);
  assert.equal(isPointInComposerDropBounds({ pageX: 91, pageY: 240 }, bounds), false);
  assert.equal(isPointInComposerDropBounds({ pageX: 250, pageY: 289 }, bounds), false);
});

test('createWorkerPillDragController tracks hover state and commits drop with cached fallback', async () => {
  const states = [];
  const drops = [];
  const controller = createWorkerPillDragController({
    onState: (state) => states.push(state),
    onDrop: (worker) => drops.push(worker.id),
  });

  const bounds = { x: 100, y: 200, width: 200, height: 60 };
  const initialMeasure = deferred();
  const releaseMeasure = deferred();
  let calls = 0;
  const measure = () => (++calls === 1 ? initialMeasure.promise : releaseMeasure.promise);

  controller.start(makeWorker({ id: 'w-1' }), 'Short', { pageX: 150, pageY: 220 }, measure);
  assert.equal(states.at(-1)?.overComposer, false);

  initialMeasure.resolve(bounds);
  await flushMicrotasks();
  assert.equal(states.at(-1)?.overComposer, true);

  controller.move({ pageX: 20, pageY: 20 });
  assert.equal(states.at(-1)?.overComposer, false);

  controller.move({ pageX: 160, pageY: 230 });
  assert.equal(states.at(-1)?.overComposer, true);

  controller.release({ pageX: 160, pageY: 230 });
  assert.equal(states.at(-1), null);
  assert.deepEqual(drops, []);

  releaseMeasure.reject(new Error('transient measure error'));
  await flushMicrotasks();
  assert.deepEqual(drops, ['w-1']);
});

test('createWorkerPillDragController measureSerial drops out-of-order stale measurements', async () => {
  const states = [];
  const controller = createWorkerPillDragController({
    onState: (state) => states.push(state),
    onDrop: () => {},
  });

  const staleResolve = deferred();
  const freshMeasure = deferred();
  const staleReject = deferred();
  const finalMeasure = deferred();
  const queue = [
    staleResolve.promise,
    freshMeasure.promise,
    staleReject.promise,
    finalMeasure.promise,
  ];

  controller.start(
    makeWorker({ id: 'w-serial' }),
    'Serial',
    { pageX: 150, pageY: 220 },
    () => queue.shift() ?? Promise.resolve(null),
  );

  controller.refresh();
  freshMeasure.resolve({ x: 100, y: 200, width: 200, height: 60 });
  await flushMicrotasks();
  assert.equal(states.at(-1)?.overComposer, true);

  staleResolve.resolve({ x: 500, y: 500, width: 20, height: 20 });
  await flushMicrotasks();
  assert.equal(states.at(-1)?.overComposer, true);

  controller.refresh();
  controller.refresh();
  finalMeasure.resolve({ x: 100, y: 200, width: 200, height: 60 });
  await flushMicrotasks();
  const countBeforeStaleReject = states.length;
  staleReject.reject(new Error('stale failure'));
  await flushMicrotasks();
  assert.equal(states.length, countBeforeStaleReject);
  assert.equal(states.at(-1)?.overComposer, true);
});

test('createWorkerPillDragController generation guards cancel and restart races', async () => {
  const states = [];
  const drops = [];
  const controller = createWorkerPillDragController({
    onState: (state) => states.push(state),
    onDrop: (worker) => drops.push(worker.id),
  });

  const bounds = { x: 100, y: 200, width: 200, height: 60 };
  const releaseMeasure1 = deferred();
  let calls1 = 0;
  controller.start(makeWorker({ id: 'w-cancelled' }), 'One', { pageX: 150, pageY: 220 }, () =>
    ++calls1 === 1 ? Promise.resolve(bounds) : releaseMeasure1.promise,
  );
  await flushMicrotasks();

  controller.release({ pageX: 150, pageY: 220 });
  controller.cancel();
  releaseMeasure1.resolve(bounds);
  await flushMicrotasks();
  assert.deepEqual(drops, []);

  const releaseMeasure2 = deferred();
  let calls2 = 0;
  controller.start(makeWorker({ id: 'w-stale-gen' }), 'Two', { pageX: 150, pageY: 220 }, () =>
    ++calls2 === 1 ? Promise.resolve(bounds) : releaseMeasure2.promise,
  );
  await flushMicrotasks();
  controller.release({ pageX: 150, pageY: 220 });

  const nextStartMeasure = deferred();
  controller.start(
    makeWorker({ id: 'w-new-gen' }),
    'Three',
    { pageX: 10, pageY: 10 },
    () => nextStartMeasure.promise,
  );
  releaseMeasure2.resolve(bounds);
  await flushMicrotasks();
  assert.deepEqual(drops, []);

  controller.cancel();
  const statesAfterCancel = states.length;
  nextStartMeasure.resolve(bounds);
  controller.move({ pageX: 150, pageY: 220 });
  controller.release({ pageX: 150, pageY: 220 });
  await flushMicrotasks();
  assert.equal(states.length, statesAfterCancel);
  assert.deepEqual(drops, []);
});
