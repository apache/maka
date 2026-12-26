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
import { pullRequestActivity } from '../app/pullRequestActivity.ts';

const pull = {
  author: 'owner',
  merged: false,
  mergedBy: null,
  mergedAt: null,
  issueComments: [],
  threads: [],
  reviews: [],
};

const time = (minute) => `2026-01-02T12:0${minute}:00Z`;

test('PR reviews, comments, threads and the merge share a chronological timeline', () => {
  const { items, reviewers } = pullRequestActivity({
    ...pull,
    merged: true,
    mergedBy: 'maintainer',
    mergedAt: time(4),
    reviews: [
      { id: 1, author: 'reviewer', state: 'COMMENTED', body: 'Feedback', submittedAt: time(0) },
      { id: 2, author: 'reviewer', state: 'APPROVED', body: '', submittedAt: time(3) },
    ],
    issueComments: [
      { id: 1, author: 'owner', body: 'Fixed', createdAt: time(2) },
      { id: 2, author: 'reviewer', body: 'Thanks', createdAt: time(5) },
    ],
    threads: [
      {
        id: 1,
        path: 'main.rs',
        line: 12,
        comments: [
          { author: 'other', body: 'Inline', createdAt: time(1) },
          { author: 'owner', body: 'Done', createdAt: time(2) },
        ],
      },
    ],
  });

  assert.deepEqual(
    items.map((item) => item.kind),
    ['review', 'thread', 'issue-comment', 'review', 'merge', 'issue-comment'],
  );
  assert.equal(new Set(items.map((item) => item.id)).size, items.length);
  assert.equal(items[0].body, 'Feedback');
  assert.equal(items[1].path, 'main.rs');
  assert.equal(items[1].line, 12);
  assert.equal(items[3].state, 'APPROVED');
  assert.equal(items[4].author, 'maintainer');
  assert.deepEqual(reviewers.sort(), ['other', 'reviewer']);
});

test('a review alone contributes both activity and a reviewer without a merge', () => {
  const { items, reviewers } = pullRequestActivity({
    ...pull,
    reviews: [
      {
        id: 7,
        author: 'reviewer',
        state: 'CHANGES_REQUESTED',
        body: 'Revise',
        submittedAt: time(1),
      },
    ],
  });

  assert.deepEqual(reviewers, ['reviewer']);
  assert.equal(items.length, 1);
  assert.equal(items[0].state, 'CHANGES_REQUESTED');
  assert.equal(items[0].author, 'reviewer');
  assert.equal(items[0].at, Date.parse(time(1)));
});

test('a merge without metadata stays visible without attributing it to the author', () => {
  const { items } = pullRequestActivity({
    ...pull,
    merged: true,
    issueComments: [{ id: 1, author: 'owner', body: 'Ready', createdAt: time(1) }],
  });
  assert.deepEqual(
    items.map((item) => item.kind),
    ['issue-comment', 'merge'],
  );
  assert.equal(items[1].author, null);
  assert.equal(items[1].at, null);
});
