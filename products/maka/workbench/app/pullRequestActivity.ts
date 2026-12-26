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

import type { GitHubPullDetail } from './reviewState';

type ActivityItem = { id: string; at: number | null } & (
  | { kind: 'issue-comment'; author: string; body: string }
  | { kind: 'review'; author: string; body: string; state: string }
  | { kind: 'thread'; author: string; body: string; path: string; line: number | null }
  | { kind: 'merge'; author: string | null }
);

function timestamp(iso: string | null): number | null {
  const at = Date.parse(iso ?? '');
  return Number.isFinite(at) ? at : null;
}

export function pullRequestActivity(detail: GitHubPullDetail | null) {
  const items: ActivityItem[] = [];
  if (!detail) return { items, reviewers: [] };
  const reviewers = new Set<string>();
  for (const thread of detail.threads) {
    const first = thread.comments[0];
    if (!first) continue;
    for (const comment of thread.comments) reviewers.add(comment.author);
    items.push({
      kind: 'thread',
      id: `th:${thread.id}`,
      at: timestamp(first.createdAt),
      author: first.author,
      body: first.body,
      path: thread.path,
      line: thread.line,
    });
  }
  for (const comment of detail.issueComments) {
    reviewers.add(comment.author);
    items.push({
      kind: 'issue-comment',
      id: `ic:${comment.id}`,
      at: timestamp(comment.createdAt),
      author: comment.author,
      body: comment.body,
    });
  }
  for (const review of detail.reviews) {
    reviewers.add(review.author);
    items.push({
      kind: 'review',
      id: `review:${review.id}`,
      at: timestamp(review.submittedAt),
      author: review.author,
      body: review.body,
      state: review.state,
    });
  }
  if (detail.merged) {
    items.push({
      kind: 'merge',
      id: 'merge',
      at: timestamp(detail.mergedAt),
      author: detail.mergedBy,
    });
  }
  reviewers.delete(detail.author);
  reviewers.delete('');
  items.sort((a, b) => (a.at ?? Infinity) - (b.at ?? Infinity));
  return { items, reviewers: [...reviewers] };
}
