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
import { documentTargets, recentLinks } from '../app/sessionLinks.ts';

test('collects links and image targets in document order, excluding code', () => {
  const link = (url) => ({ type: 'link', url, content: [{ type: 'text', text: 'Read more' }] });
  const document = {
    blocks: [
      { type: 'list', items: [{ children: [{ type: 'paragraph', content: [link('notes.md')] }] }] },
      { type: 'codeBlock', code: 'https://ignored.example', content: [link('ignored')] },
      { type: 'table', head: [], rows: [[{ content: [{ type: 'image', src: 'attachment:x' }] }]] },
    ],
    footnotes: [{ children: [{ type: 'paragraph', content: [link('https://example.org')] }] }],
  };
  assert.deepEqual(documentTargets(document), [
    { target: 'notes.md', label: 'Read more' },
    { target: 'attachment:x', label: '' },
    { target: 'https://example.org', label: 'Read more' },
  ]);
});

test('retains the newest mention of each target and distinguishes scoped file targets', () => {
  const web = { target: 'https://example.org', key: 'https://example.org', sessionId: 'a', at: 1 };
  const file = { target: 'notes.md', key: '["a","notes.md"]', sessionId: 'a', at: 2 };
  const other = { ...file, key: '["b","notes.md"]', sessionId: 'b' };
  const latest = { ...web, at: 3, sessionId: 'b' };
  assert.deepEqual(recentLinks([latest, file, web, other]), [latest, other, file]);
});
