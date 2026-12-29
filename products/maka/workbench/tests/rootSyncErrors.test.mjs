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
import { createRootSyncErrorReporter } from '../app/rootSyncErrors.ts';

test('background sync failures report once until recovery', () => {
  const reported = [];
  const reporter = createRootSyncErrorReporter((reason) => reported.push(reason));
  const unreachable = 'Maka Server HTTP request failed';
  reporter.fail(unreachable);
  reporter.fail(unreachable);
  reporter.fail(new Error(unreachable));
  assert.deepEqual(reported, [unreachable]);
  reporter.succeed();
  reporter.fail(unreachable);
  assert.equal(reported.length, 2);
});

test('alternating background failures report each distinct error once per outage', () => {
  const reported = [];
  const reporter = createRootSyncErrorReporter((reason) => reported.push(reason));
  reporter.fail('Maka Server HTTP request failed');
  reporter.fail('Maka Server relay request failed');
  reporter.fail('Maka Server HTTP request failed');
  reporter.fail('Maka Server relay request failed');
  assert.deepEqual(reported, [
    'Maka Server HTTP request failed',
    'Maka Server relay request failed',
  ]);
});
