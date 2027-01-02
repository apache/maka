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
import { registerHooks } from 'node:module';
import test from 'node:test';

export const platform = { idiom: 'desktop' };
export const context = (value) => () => value;
export const signal = (value) =>
  Object.assign(() => value, {
    set(next) {
      value = next;
    },
  });
export const Storage = {};

test('toolbar edits preserve unread preferences across failures and recovery', async (t) => {
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      return specifier === 'nsh'
        ? { url: import.meta.url, shortCircuit: true }
        : next(specifier, context);
    },
  });
  t.after(() => hooks.deregister());
  const { composerToolbar: toolbar } = await import('../app/composerToolbar.ts');
  const previous = {
    layout: ['model', 'workspace', 'permissions', 'spacer', 'usage', 'context', 'role'],
    contextUsage: 'high',
    usageLimits: false,
    rolePicker: true,
    bakaWorkerPills: 'always',
  };
  let saved = JSON.stringify(previous);
  let readable = false;
  Storage.getItem = async () => {
    if (!readable) throw new Error('storage unavailable');
    return saved;
  };
  Storage.setItem = async (_, value) => {
    saved = value;
  };
  await toolbar.initialize();
  toolbar.setRolePicker(false);
  await toolbar.whenIdle();
  assert.deepEqual(JSON.parse(saved), previous);

  readable = true;
  toolbar.setUsageLimits(true);
  await toolbar.whenIdle();
  assert.deepEqual(JSON.parse(saved), { ...previous, rolePicker: false, usageLimits: true });
});
