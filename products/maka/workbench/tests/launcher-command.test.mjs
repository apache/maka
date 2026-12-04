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
import { watchLauncherCommand } from '../app/launcherCommand.ts';

function open() {
  const initial = Promise.withResolvers();
  const values = [];
  let changed;
  const close = watchLauncherCommand(
    {
      call: () => initial.promise,
      on: (_, handler) => {
        changed = handler;
        return () => {
          changed = undefined;
        };
      },
    },
    (held) => values.push(held),
  );
  return { values, resolve: initial.resolve, change: (held) => changed?.(held), close };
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
