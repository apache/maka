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

import { strict as assert } from 'node:assert';
import { test } from 'node:test';
import {
  appendStep,
  copyLog,
  diagnosticFile,
  DiagnosticTimers,
  matchesStep,
  type ConnectionStep,
  type ConnectionEntry,
} from '../app/state/connectionHistory.ts';

test('a failed scan is available before pairing and never retains the original payload', () => {
  const scan = { source: 'scan', stage: 'qr', outcome: 'invalid', ms: 3 };
  const history = appendStep(
    [],
    { ...scan, uri: 'private', error: 'private', rootId: 'private' },
    123,
  );
  assert.deepEqual(history, [{ ...scan, sequence: 1, at: 123 }]);
  for (const field of ['source', 'stage', 'outcome', 'ms', 'code', 'route', 'timings']) {
    assert.equal(appendStep(history, { ...scan, [field]: 'private' }), history);
  }
});

test('a successful retry does not replace the preceding timeout or grow history indefinitely', () => {
  let history: ConnectionEntry[] = [];
  for (let i = 0; i < 104; i++)
    history = appendStep(history, {
      source: 'server',
      stage: 'waitConnected',
      outcome: 'timedOut',
      ms: 5001,
      timings: [
        ['route', 4500],
        ['waitConnected', 430],
      ],
    });
  history = appendStep(history, { source: 'server', stage: 'install', outcome: 'ok', ms: 2 });
  assert.equal(history.length, 100);
  assert.deepEqual(
    history
      .slice(0, 2)
      .map(({ stage, outcome, timings }) => [stage, outcome, timings?.at(-1)?.[1]]),
    [
      ['install', 'ok', undefined],
      ['waitConnected', 'timedOut', 430],
    ],
  );
});

test('time, failure and route filters intersect across hosts without guessing a path', () => {
  const a = {
    source: 'server',
    stage: 'waitConnected',
    outcome: 'timedOut',
    route: 'relay',
    root: 'computer-12',
    ms: 5000,
  };
  let log = appendStep([], a, 0);
  log = appendStep(log, { ...a, root: 'computer-13', route: null }, 50);
  log = appendStep(log, { ...a, root: 'computer-14', route: 'direct' }, 60);
  log = appendStep(
    log,
    {
      ...a,
      rootId: 'private',
      query: 'private',
      error: 'private',
      timings: [
        ['route', 150],
        ['waitConnected', 4800],
      ],
    },
    70,
  );
  log = appendStep(log, { ...a, root: 'computer-13', outcome: 'ok' }, 80);
  const visible = log.filter((e) =>
    matchesStep(e, { minutes: 5, status: 'failed', kind: 'relay' }, 300000),
  );
  assert.deepEqual(
    visible.map((e) => e.at),
    [70],
  );
  assert.match(
    copyLog(visible),
    /computer-12 · server · relay · waitConnected · timedOut · 5000ms · route:150ms \/ waitConnected:4800ms/,
  );
  assert.doesNotMatch(copyLog(visible), /private|computer-13/);
  assert.equal(copyLog([]), '');
});

test('only validated phase durations are retained, not references to the event', () => {
  const event = {
    source: 'websocket',
    stage: 'channel',
    ms: 10,
    outcome: 'io',
    timings: [['channel', 9]],
  };
  const log = appendStep([], event);
  event.timings[0][0] = 'private';
  assert.match(copyLog(log), /channel:9ms/);
  for (const timings of [
    event.timings,
    [['channel', 11]],
    [['channel', NaN]],
    [['channel', 1, 'private']],
    [['validate', 1]],
  ])
    assert.equal(appendStep(log, { ...event, timings }), log);
});

test('manual close is not a failure, but a broken connection can match both filters', () => {
  const host = { source: 'host', ms: 2100, route: 'direct' };
  const first = appendStep([], { ...host, stage: 'disconnect', outcome: 'ok' });
  const log = appendStep(first, { ...host, stage: 'lost', outcome: 'transport' });
  assert.equal(
    log.filter((e) => matchesStep(e, { minutes: 0, status: 'closed', kind: 'all' }, Date.now()))
      .length,
    2,
  );
  assert.deepEqual(
    log
      .filter((e) => matchesStep(e, { minutes: 0, status: 'failed', kind: 'all' }, Date.now()))
      .map((e) => e.stage),
    ['lost'],
  );
});

test('diagnostic text exports the visible snapshot and scope, never the bridge payload', () => {
  const timeout = {
    source: 'server',
    stage: 'directory',
    outcome: 'timedOut',
    ms: 5001,
    token: 'secret',
    url: 'https://private',
    error: 'raw',
  };
  const log = appendStep(appendStep([], timeout), {
    source: 'catalog',
    stage: 'firstWatchDelivery',
    outcome: 'ok',
    ms: 32,
    root: 'computer-15',
  });
  const all = diagnosticFile(log, { minutes: 0, status: 'all', kind: 'all' });
  assert.match(all, /Records: 2/);
  assert.match(all, /computer-15 · catalog · firstWatchDelivery/);
  assert.doesNotMatch(all, /secret|private|raw/);
  const filter = { minutes: 5, status: 'failed', kind: 'server' } as const;
  const text = diagnosticFile(
    log.filter((step) => matchesStep(step, filter, Date.now())),
    filter,
  );
  assert.match(text, /Time: 5 min \| Status: failed \| Connection: server \| Records: 1/);
  assert.match(text, /server · directory · timedOut · 5001ms/);
  assert.doesNotMatch(text, /catalog|computer-15/);
});

test('a delayed native event uses completion time for filtering and rejects malformed timestamps', () => {
  const event = {
    source: 'background',
    stage: 'waitConnected',
    outcome: 'timedOut',
    ms: 5000,
    at: 1000,
  };
  const [step] = appendStep([], event, 302000);
  assert.equal(matchesStep(step, { minutes: 5, status: 'failed', kind: 'all' }, 302000), false);
  for (const at of ['private', -1, Infinity, Number.MAX_SAFE_INTEGER])
    assert.deepEqual(appendStep([], { ...event, at }), []);
});

test('each catalog watch reports only its first delivery or error, not list readiness', () => {
  let log: ConnectionEntry[] = [];
  const record = (step: ConnectionStep) => {
    log = appendStep(log, step);
  };
  const deliveries = new DiagnosticTimers();
  deliveries.reset(true);
  const a = {};
  const b = {};
  deliveries.start(a);
  deliveries.start(b);
  record(deliveries.firstCatalogDelivery(a, 'ok')!);
  record(deliveries.firstCatalogDelivery(b, 'failed')!);
  assert.equal(deliveries.firstCatalogDelivery(a, 'failed'), undefined);
  assert.equal(deliveries.firstCatalogDelivery(b, 'ok'), undefined);
  assert.deepEqual(
    log.map((e) => [e.stage, e.outcome]),
    [
      ['firstWatchDelivery', 'failed'],
      ['firstWatchDelivery', 'ok'],
    ],
  );
});

test('disabled catalog watches do not read the clock and old timers cannot survive reset', (t) => {
  const clock = t.mock.method(Date, 'now');
  const deliveries = new DiagnosticTimers();
  const watch = {};
  deliveries.start(watch);
  assert.equal(deliveries.firstCatalogDelivery(watch, 'ok'), undefined);
  assert.equal(deliveries.startProbe(), undefined);
  assert.equal(clock.mock.callCount(), 0);
  deliveries.reset(true);
  deliveries.start(watch);
  deliveries.reset(false);
  deliveries.start({});
  deliveries.reset(true);
  assert.equal(deliveries.firstCatalogDelivery(watch, 'failed'), undefined);
  assert.equal(clock.mock.callCount(), 1);
  deliveries.start(watch);
  deliveries.reset(true);
  assert.equal(deliveries.firstCatalogDelivery(watch, 'ok'), undefined);
});

test('an unfinished dial keeps the real endpoint without claiming a failure or success', () => {
  const event = {
    source: 'saved',
    root: 'lab_42',
    name: 'Lab Mac',
    address: '[2001:db8::1]:443',
    route: 'direct',
    attempt: 7,
    stage: 'waitConnected',
    outcome: 'observed',
    ms: 900,
    code: 61,
    uri: 'maka://ticket/secret',
  };
  const log = appendStep([], event);
  for (const status of ['failed', 'ok'] as const)
    assert.equal(matchesStep(log[0], { minutes: 0, kind: 'all', status }, Date.now()), false);
  const text = copyLog(log);
  assert.match(
    text,
    /Lab Mac · lab_42 · \[2001:db8::1\]:443 · 61 · #7 · saved · direct · waitConnected · observed/,
  );
  assert.doesNotMatch(text, /secret/);
  assert.deepEqual(appendStep([], { ...event, address: 'example.org/?token=private' }), []);
});
