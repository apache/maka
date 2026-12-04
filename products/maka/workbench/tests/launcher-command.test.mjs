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
import { supportsLauncherCommand, watchLauncherCommand } from '../app/launcherCommand.ts';

test('macOS and Windows both use the persistent launcher command watcher', () => {
  assert.equal(supportsLauncherCommand('macos'), true);
  assert.equal(supportsLauncherCommand('windows'), true);
  assert.equal(supportsLauncherCommand('linux'), false);
});

function open(active = true) {
  const requests = [];
  const values = [];
  let changed;
  const { close, focus } = watchLauncherCommand(
    {
      call: () => {
        const request = Promise.withResolvers();
        requests.push(request);
        return request.promise;
      },
      on: (_, handler) => {
        changed = handler;
        return () => {
          changed = undefined;
        };
      },
    },
    (held) => values.push(held),
    active,
  );
  return {
    values,
    focus,
    requests,
    subscribed: () => changed !== undefined,
    resolve: (value) => requests[0].resolve(value),
    change: (held) => changed?.(held),
    close,
  };
}

test('opening with Control held shows hints until release', async () => {
  const launcher = open();
  launcher.resolve(true);
  await Promise.resolve();
  launcher.change(false);
  assert.deepEqual(launcher.values, [true, false]);
});

test('release and blur cannot be undone by a delayed initial snapshot', async () => {
  const launcher = open();
  launcher.change(true);
  launcher.change(false);
  launcher.resolve(true);
  await Promise.resolve();
  assert.deepEqual(launcher.values, [true, false]);

  const reopened = open();
  reopened.close();
  reopened.change(true);
  reopened.resolve(true);
  await Promise.resolve();
  assert.deepEqual(reopened.values, []);
});

test('blur consumes transitions and refocus queries a fresh snapshot', async () => {
  const launcher = open(false);
  launcher.change(true);
  assert.equal(launcher.requests.length, 0);
  launcher.focus(true);
  launcher.change(true);
  launcher.focus(false);
  assert.equal(launcher.subscribed(), true);
  for (let i = 0; i < 300; i++) launcher.change(i % 2 === 0);
  launcher.focus(true);
  launcher.requests[1].resolve(true);
  launcher.requests[0].resolve(false);
  await Promise.resolve();
  assert.deepEqual(launcher.values, [true, false, true]);
  launcher.close();
});

test('an unavailable snapshot is silent and leaves the event listener usable', async () => {
  const launcher = open();
  launcher.requests[0].reject(new Error('unavailable'));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(launcher.values, []);
  launcher.change(true);
  assert.deepEqual(launcher.values, [true]);
  launcher.close();
});
