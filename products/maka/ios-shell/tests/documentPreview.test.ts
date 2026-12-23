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
import { documentCandidate, documentResult, documentRoute } from '../app/state/documentPreview.ts';

const presented = {};
const failure = { route: 'viewer', action: 'previewFailed' };

test('media and unresolved attachments bypass Quick Look; unsupported files stay in the viewer', () => {
  assert.equal(documentCandidate(undefined), null);
  for (const mimeType of ['image/png', 'video/mp4'])
    assert.equal(documentCandidate({ mimeType }), null);
  const file = { name: 'Report.pdf', mimeType: 'application/pdf' };
  assert.deepEqual(documentCandidate(file), file);
  assert.deepEqual(documentRoute({ kind: 'ready', url: 'blob:html' }, false), { kind: 'viewer' });
});

test('only a ready chat document presents its verified URL; failure keeps retry available', () => {
  for (const kind of ['loading', 'failed'] as const)
    assert.deepEqual(documentRoute({ kind }, true), { kind: 'download' });
  assert.deepEqual(documentRoute({ kind: 'ready', url: 'blob:verified' }, true), {
    kind: 'native',
    url: 'blob:verified',
  });
  assert.deepEqual(documentResult(presented, presented, 'failed'), failure);
  assert.deepEqual(documentResult(presented, presented, 'dismissed'), { route: 'close' });
});

test('draft zero keeps its viewer before and after manual Quick Look', () => {
  assert.deepEqual(documentRoute({ kind: 'ready', url: 'blob:draft' }, true, 0), {
    kind: 'viewer',
  });
  assert.deepEqual(documentResult(presented, presented, 'dismissed', 0), {
    route: 'viewer',
    action: null,
  });
  assert.deepEqual(documentResult(presented, presented, 'failed', 0), failure);
});

test('disposal invalidates both late failures and late dismissals', () => {
  assert.equal(documentResult({}, presented, 'failed'), null);
  assert.equal(documentResult(null, presented, 'failed'), null);
  assert.equal(documentResult(null, presented, 'dismissed'), null);
});
