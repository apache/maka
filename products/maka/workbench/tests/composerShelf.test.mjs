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

import test from 'node:test';
import assert from 'node:assert/strict';
import { composerHasShelf } from '../../../../plugins/agent/composer/ui/composerShelf.ts';

function sessionWithQueue(entries, opts = {}) {
  return {
    sessionId: opts.sessionId ?? 's1',
    goal: opts.goal ?? null,
    sends: () => opts.sends ?? [],
    queue: {
      snapshot: () => (entries ? { revision: 1, entries } : null),
    },
  };
}

test('composerHasShelf ignores non-user origin queue entries so background deltas do not trigger tray inset jitter', () => {
  const session = sessionWithQueue([
    {
      messageId: 'bg-worker',
      kind: 'followup',
      origin: { kind: 'session', sessionId: 'worker-1' },
      text: 'worker finished',
    },
    {
      messageId: 'bg-facts',
      kind: 'held',
      origin: { kind: 'scheduled_task', taskId: 'task-1' },
      text: 'facts delta',
    },
  ]);
  assert.equal(composerHasShelf({ shelfStatusCount: 0, session, detailsVisible: null }), false);
});

test('composerHasShelf returns true for user-authored followup and held queue entries', () => {
  for (const kind of ['followup', 'held']) {
    const session = sessionWithQueue([
      { messageId: 'u1', kind, origin: null, text: 'user message' },
    ]);
    assert.equal(composerHasShelf({ shelfStatusCount: 0, session, detailsVisible: null }), true);
  }
});

test('composerHasShelf reads synchronous detailsVisible accessor for the active session without 1-frame lag', () => {
  let todoShown = false;
  const detailsVisible = { sessionId: 's1', read: () => todoShown };
  const session = sessionWithQueue([]);

  assert.equal(composerHasShelf({ shelfStatusCount: 0, session, detailsVisible }), false);
  todoShown = true;
  assert.equal(composerHasShelf({ shelfStatusCount: 0, session, detailsVisible }), true);
  todoShown = false;
  assert.equal(composerHasShelf({ shelfStatusCount: 0, session, detailsVisible }), false);

  // Stale accessor from another session must not leak into a newly switched session.
  todoShown = true;
  assert.equal(
    composerHasShelf({
      shelfStatusCount: 0,
      session: sessionWithQueue([], { sessionId: 's2' }),
      detailsVisible,
    }),
    false,
  );
});
