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
  createInitialMarkdownImageState,
  onMarkdownImageElementError,
  onMarkdownImageReadFailure,
  onMarkdownImageReadStart,
  onMarkdownImageReadSuccess,
} from '../app/markdownImageStateCore.ts';

const samePath = (a, b) => JSON.stringify(a) === JSON.stringify(b);

test('disk cache hit keeps mounted source on unchanged silent revalidation', () => {
  const cached = {
    kind: 'disk',
    uri: 'asset:/file-image/v1',
    diskPath: { relative: 'chart.png' },
    dimensions: { width: 640, height: 360 },
  };
  let state = createInitialMarkdownImageState(cached);
  state = onMarkdownImageReadStart(state, true);
  assert.equal(state.source?.uri, 'asset:/file-image/v1');
  assert.deepEqual(state.dimensions, { width: 640, height: 360 });

  const settled = onMarkdownImageReadSuccess(
    state,
    { kind: 'disk', uri: 'asset:/file-image/v1', diskPath: { relative: 'chart.png' } },
    cached.dimensions,
    samePath,
    true,
  );
  assert.equal(settled.replaceSource, false);
  assert.equal(settled.state.fromCache, false);
  assert.equal(settled.state.revalidating, false);
  assert.deepEqual(settled.state.dimensions, { width: 640, height: 360 });
});

test('cached disk image onError before silent revalidation resolves remounts on same URI and settles to error on retry failure', () => {
  const cached = {
    kind: 'disk',
    uri: 'asset:/file-image/v1',
    diskPath: { relative: 'broken.png' },
  };
  let state = createInitialMarkdownImageState(cached);
  state = onMarkdownImageReadStart(state, true);

  // Decode fails before readFile resolves: unmount failed <Image> and drop cache without flashing error.
  const firstError = onMarkdownImageElementError(state, 'decode failed');
  assert.equal(firstError.invalidateCache, true);
  assert.equal(firstError.retryRead, false);
  assert.equal(firstError.state.source, null);
  assert.equal(firstError.state.error, null);
  assert.equal(firstError.state.fromCache, false);
  assert.equal(firstError.state.revalidating, true);

  // Silent revalidation finishes with the exact same URI/path -> must replace source (null -> v1) so <Image> remounts.
  const settled = onMarkdownImageReadSuccess(
    firstError.state,
    { kind: 'disk', uri: 'asset:/file-image/v1', diskPath: { relative: 'broken.png' } },
    undefined,
    samePath,
    true,
  );
  assert.equal(settled.replaceSource, true);
  assert.equal(settled.state.source?.uri, 'asset:/file-image/v1');
  assert.equal(settled.state.fromCache, false);
  assert.equal(settled.state.revalidating, false);

  // Remounted <Image> fails again (corrupt bytes or NSH FAILURE_TTL) -> terminal error + Retry affordance.
  const secondError = onMarkdownImageElementError(settled.state, 'decode failed');
  assert.equal(secondError.retryRead, false);
  assert.equal(secondError.invalidateCache, true);
  assert.equal(secondError.state.error, 'decode failed');
  assert.equal(secondError.state.dimensions, null);
});

test('cached disk image onError before silent revalidation recovers cleanly when file changed on disk or was deleted', () => {
  const cached = {
    kind: 'disk',
    uri: 'asset:/file-image/v1',
    diskPath: { relative: 'diagram.png' },
    dimensions: { width: 400, height: 200 },
  };
  let state = createInitialMarkdownImageState(cached);
  state = onMarkdownImageReadStart(state, true);

  const errDuringRevalidate = onMarkdownImageElementError(state, 'File changed');
  assert.equal(errDuringRevalidate.state.source, null);
  assert.equal(errDuringRevalidate.state.error, null);

  // Case A: silent revalidation returns new version URI -> mounts cleanly with no error flash.
  const updated = onMarkdownImageReadSuccess(
    errDuringRevalidate.state,
    { kind: 'disk', uri: 'asset:/file-image/v2', diskPath: { relative: 'diagram.png' } },
    undefined,
    samePath,
    true,
  );
  assert.equal(updated.replaceSource, true);
  assert.equal(updated.state.source?.uri, 'asset:/file-image/v2');
  assert.equal(updated.state.error, null);

  // Case B: silent revalidation fails (file removed) -> enters terminal error state.
  const failed = onMarkdownImageReadFailure('This file no longer exists.');
  assert.equal(failed.invalidateCache, true);
  assert.equal(failed.state.source, null);
  assert.equal(failed.state.error, 'This file no longer exists.');
});

test('immutable cache hit onError triggers a fresh non-silent read', () => {
  const state = createInitialMarkdownImageState({
    kind: 'immutable',
    uri: 'asset:/attachment-image/1',
    dimensions: { width: 100, height: 100 },
  });
  const err = onMarkdownImageElementError(state, 'evicted');
  assert.equal(err.invalidateCache, true);
  assert.equal(err.retryRead, true);
  assert.equal(err.state.source, null);
  assert.equal(err.state.fromCache, false);
});
