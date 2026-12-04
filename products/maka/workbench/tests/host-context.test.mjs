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

const appRoot = new URL('../app/', import.meta.url);
let sequence = 0;

async function loadTwoBundles(t) {
  const id = ++sequence;
  delete globalThis[Symbol.for('maka.hostContext')];
  const nshMock = `// ${id}
    export const context = (initial) => {
      let current = initial;
      const read = () => current;
      read.Provider = ({ value, children }) => {
        const previous = current;
        current = value;
        try {
          return typeof children === 'function' ? children() : children;
        } finally {
          current = previous;
        }
      };
      return read;
    };`;
  const hostMock = `export const host = {}; // ${id}`;
  const textMock = `export class UiError extends Error {} // ${id}`;
  const localeMock = `export const tr = (s) => s; // ${id}`;
  const assetMock = `export const immutableAsset = (u) => u; // ${id}`;

  const hooks = registerHooks({
    resolve(specifier, ctx, next) {
      if (specifier === 'nsh') {
        return { url: `data:text/javascript,${encodeURIComponent(nshMock)}`, shortCircuit: true };
      }
      if (specifier === 'maka/host') {
        return { url: `data:text/javascript,${encodeURIComponent(hostMock)}`, shortCircuit: true };
      }
      if (ctx.parentURL?.includes('/host.ts')) {
        if (specifier === './text') {
          return {
            url: `data:text/javascript,${encodeURIComponent(textMock)}`,
            shortCircuit: true,
          };
        }
        if (specifier === './locale') {
          return {
            url: `data:text/javascript,${encodeURIComponent(localeMock)}`,
            shortCircuit: true,
          };
        }
        if (specifier === './immutableAsset') {
          return {
            url: `data:text/javascript,${encodeURIComponent(assetMock)}`,
            shortCircuit: true,
          };
        }
      }
      return next(specifier, ctx);
    },
  });
  t.after(() => {
    hooks.deregister();
    delete globalThis[Symbol.for('maka.hostContext')];
  });
  return {
    conversations: await import(new URL(`host.ts?f=${id}&b=conversations`, appRoot)),
    composer: await import(new URL(`host.ts?f=${id}&b=composer`, appRoot)),
  };
}

test('HostProvider shares its context across independent UI bundles and still rejects unbound useHost', async (t) => {
  const { conversations, composer } = await loadTwoBundles(t);

  assert.equal(conversations.HostProvider, composer.HostProvider);
  assert.throws(() => composer.useHost(), /A bound application Host must be provided./);

  const boundHost = { tag: 'session-host' };
  const observed = conversations.HostProvider({
    value: boundHost,
    children: () => composer.useHost(),
  });
  assert.equal(observed, boundHost);
  assert.throws(() => composer.useHost(), /A bound application Host must be provided./);
});
