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
import { computeStorageSegments, formatBytes } from '../src/lib/storage.ts';

test('formatBytes formats byte sizes cleanly across units', () => {
  assert.equal(formatBytes(0), '0 B');
  assert.equal(formatBytes(-10), '0 B');
  assert.equal(formatBytes(512), '512 B');
  assert.equal(formatBytes(1536), '1.50 KB');
  assert.equal(formatBytes(12 * 1024), '12.0 KB');
  assert.equal(formatBytes(250 * 1024 * 1024), '250 MB');
  assert.equal(formatBytes(2.5 * 1024 * 1024 * 1024), '2.50 GB');
});

test('computeStorageSegments splits active, orphan, and reclaimable proportions cleanly', () => {
  assert.deepEqual(
    computeStorageSegments({
      mirrorActiveBytes: 0,
      mirrorReclaimableBytes: 0,
      totalContentBytes: 0,
      orphanContentBytes: 0,
    }),
    { activePct: 0, orphanPct: 0, reclaimablePct: 0 },
  );

  const seg = computeStorageSegments({
    mirrorActiveBytes: 800,
    mirrorReclaimableBytes: 200,
    totalContentBytes: 1000,
    orphanContentBytes: 250,
  });
  assert.equal(Math.round(seg.activePct), 60);
  assert.equal(Math.round(seg.orphanPct), 20);
  assert.equal(Math.round(seg.reclaimablePct), 20);
});
