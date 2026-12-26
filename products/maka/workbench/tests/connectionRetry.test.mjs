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
  isRetryableStreamFailure,
  MAX_CLEAN_STREAM_ENDS,
  RetryTimer,
  STREAM_RETRY_INITIAL_MS,
  STREAM_RETRY_MAX_MS,
  STREAM_STABLE_MS,
  StreamRetry,
} from '../app/connectionRetry.ts';

test('classifies transient Host failures without retrying deterministic errors', () => {
  for (const message of [
    'Host admission is paused',
    'Host subscription was cancelled',
    'client query cancelled',
    'client scope is closing',
    'Host endpoint "agent" is unavailable.',
    'original Host registration is no longer available',
    'Host rejected call or control request: Host admission is paused',
    "Root 'root-a' is disconnected",
    'Co-located Root root-a disconnected',
    'transport I/O error: connection reset',
    'Host protocol violation: Host closed channel mid-frame body',
  ]) {
    assert.equal(isRetryableStreamFailure(new Error(message)), true, message);
  }
  assert.equal(
    isRetryableStreamFailure(
      Object.assign(new Error('offline'), { name: 'HostOfflineError', code: 'host_offline' }),
    ),
    true,
  );
  assert.equal(
    isRetryableStreamFailure(
      Object.assign(new Error('retired'), {
        name: 'HostBindingRetiredError',
        code: 'binding_retired',
      }),
    ),
    true,
  );
  assert.equal(
    isRetryableStreamFailure(
      Object.assign(new Error('endpoint'), {
        name: 'HostEndpointUnavailableError',
        code: 'endpoint_unavailable',
      }),
    ),
    true,
  );
  assert.equal(
    isRetryableStreamFailure(
      Object.assign(new Error('service unavailable'), { name: 'ApiError', status: 503 }),
    ),
    true,
  );

  for (const failure of [
    new Error('Invalid GitHub repository name'),
    new Error('Host endpoint is not a method'),
    Object.assign(new Error('revoked'), { name: 'HostOfflineError', code: 'host_revoked' }),
    Object.assign(new Error('bad request'), { name: 'ApiError', status: 400 }),
  ]) {
    assert.equal(isRetryableStreamFailure(failure), false, String(failure));
  }
});

test('backoff grows to the cap and only resets after a stable attempt with snapshot progress', () => {
  let now = 0;
  const retry = new StreamRetry(() => now);
  const attempt = ({ progress, elapsed }) => {
    retry.beginAttempt();
    retry.opened();
    now += elapsed;
    if (progress) retry.progress();
    return retry.nextDelay();
  };

  assert.equal(attempt({ progress: true, elapsed: STREAM_STABLE_MS }), STREAM_RETRY_INITIAL_MS);
  assert.equal(attempt({ progress: false, elapsed: STREAM_STABLE_MS + 500 }), 500);
  assert.equal(attempt({ progress: true, elapsed: STREAM_STABLE_MS - 1 }), 1000);
  assert.equal(attempt({ progress: true, elapsed: STREAM_STABLE_MS }), STREAM_RETRY_INITIAL_MS);

  let delay = 500;
  for (let index = 0; index < 10; index += 1) {
    assert.equal(attempt({ progress: false, elapsed: STREAM_STABLE_MS }), delay);
    delay = Math.min(delay * 2, STREAM_RETRY_MAX_MS);
  }
  assert.equal(delay, STREAM_RETRY_MAX_MS);
});

test('an attempt that fails before opening keeps the existing backoff', () => {
  let now = 0;
  const retry = new StreamRetry(() => now);
  retry.beginAttempt();
  retry.opened();
  now += STREAM_STABLE_MS;
  retry.progress();
  assert.equal(retry.nextDelay(), STREAM_RETRY_INITIAL_MS);

  retry.beginAttempt();
  now += 10 * STREAM_STABLE_MS;
  assert.equal(retry.nextDelay(), 500);
});

test('clean stream ends are bounded and snapshot progress resets the count', () => {
  const retry = new StreamRetry(() => 0);
  for (let index = 0; index < MAX_CLEAN_STREAM_ENDS; index += 1) {
    assert.equal(retry.cleanEnd(), true);
  }
  assert.equal(retry.cleanEnd(), false);
  retry.progress();
  assert.equal(retry.cleanEnd(), true);
});

test('RetryTimer invokes timer functions against the global object instead of the timer', () => {
  let scheduleThis;
  let cancelThis;
  const timers = new RetryTimer(
    function () {
      scheduleThis = this;
      return 1;
    },
    function () {
      cancelThis = this;
    },
  );
  timers.schedule(250, () => {});
  timers.cancel();
  assert.equal(scheduleThis, globalThis);
  assert.equal(cancelThis, globalThis);
});

test('RetryTimer cancels pending work before scheduling a replacement', () => {
  const scheduled = [];
  const cleared = [];
  let nextId = 0;
  const timers = new RetryTimer(
    (task, delay) => {
      const id = ++nextId;
      scheduled.push({ id, task, delay });
      return id;
    },
    (id) => cleared.push(id),
  );
  let runs = 0;
  timers.schedule(250, () => {
    runs += 1;
  });
  timers.schedule(500, () => {
    runs += 1;
  });
  assert.deepEqual(
    scheduled.map((entry) => entry.delay),
    [250, 500],
  );
  assert.deepEqual(cleared, [1]);
  scheduled[1].task();
  assert.equal(runs, 1);
  timers.cancel();
  assert.deepEqual(cleared, [1]);
});
