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
  formatExpiryDate,
  parseExpiryDate,
  requestFilterChange,
} from '../app/memorySettingsCore.ts';

test('formatExpiryDate formats local-timezone milliseconds as YYYY-MM-DD and handles empty inputs', () => {
  assert.equal(formatExpiryDate(null), '');
  assert.equal(formatExpiryDate(undefined), '');
  assert.equal(formatExpiryDate(Number.NaN), '');
  assert.equal(formatExpiryDate(new Date(2027, 0, 9, 23, 59, 59, 999).getTime()), '2027-01-09');
});

test('parseExpiryDate parses valid local end-of-day dates, blanks, and rejects invalid calendar dates', () => {
  assert.deepEqual(parseExpiryDate(''), { ok: true, value: null });
  assert.deepEqual(parseExpiryDate('   '), { ok: true, value: null });

  const parsed = parseExpiryDate('2027-03-15');
  assert.equal(parsed.ok, true);
  if (parsed.ok) {
    assert.equal(parsed.value, new Date(2027, 2, 15, 23, 59, 59, 999).getTime());
    assert.equal(formatExpiryDate(parsed.value), '2027-03-15');
  }

  assert.deepEqual(parseExpiryDate('2027-02-30'), { ok: false });
  assert.deepEqual(parseExpiryDate('2027/03/15'), { ok: false });
  assert.deepEqual(parseExpiryDate('tomorrow'), { ok: false });
});

test('requestFilterChange routes filter switches through discard.leave to protect unsaved drafts', () => {
  let applied = null;
  let pending = null;
  const changed = requestFilterChange(
    'all',
    'pinned',
    (action) => {
      pending = action;
    },
    (next) => {
      applied = next;
    },
  );
  assert.equal(changed, true);
  assert.equal(applied, null, 'filter switch must wait for discard confirmation');
  assert.equal(typeof pending, 'function');
  pending();
  assert.equal(applied, 'pinned');

  assert.equal(
    requestFilterChange(
      'pinned',
      'pinned',
      () => {
        throw new Error('no-op switch must not invoke discard.leave');
      },
      () => {},
    ),
    false,
  );

  assert.equal(
    requestFilterChange(
      'all',
      'auto',
      () => {
        throw new Error('unsupported filter must not invoke discard.leave');
      },
      () => {},
    ),
    false,
  );
});
