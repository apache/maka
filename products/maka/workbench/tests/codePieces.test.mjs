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

test('wrapped tool output preserves lines and aligned gutters across piece boundaries', async () => {
  const hooks = registerHooks({
    resolve(name, context, next) {
      if (name === './locale') {
        return {
          url: 'data:text/javascript,export function tr(){throw Error()}',
          shortCircuit: true,
        };
      }
      return next(name, context);
    },
  });
  try {
    const { codePieces } = await import('../app/codePieces.ts');
    const lines = Array.from({ length: 68 }, (_, i) => (i === 64 ? '界'.repeat(11) : 'word'));
    const gutter = lines.map((_, i) => String(i + 1));
    const pieces = codePieces(lines.join('\n'), gutter.join('\n'), 110);
    assert.deepEqual(
      pieces.map((p) => p.index),
      [0, 1],
    );
    assert.deepEqual(
      pieces.map((p) => p.text.split('\n').length),
      [65, 3],
    );
    assert.deepEqual(
      pieces.flatMap((p) => p.text.split('\n')),
      lines,
    );
    assert.deepEqual(
      pieces.flatMap((p) => p.gutter.split('\n')),
      gutter.map((n) => n.padStart(2)),
    );
    assert.deepEqual(codePieces('\nword\n', '1\n2\n3', 110), [
      { index: 0, text: '\nword\n', gutter: '1\n2\n3' },
    ]);
  } finally {
    hooks.deregister();
  }
});
