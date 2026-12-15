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

import {
  appendDailyTask,
  appendTaskToMarkdown,
  dailyNoteIdForDate,
  dailyNoteTemplate,
  ensureDailyNote,
  formatLocalDate,
  isDailyNoteId,
  isNoteAlreadyExistsError,
  isTodayNoteId,
  normalizeTaskText,
  parseDailyNoteDate,
} from './dailyNote.ts';

function makeDoc(overrides = {}) {
  return {
    id: 'daily/2026-12-15',
    title: '2026-12-15',
    uri: 'note://daily/2026-12-15',
    content: '# 2026-12-15\n\n',
    revision: 'rev-1',
    updatedAt: 1000,
    ...overrides,
  };
}

test('formatLocalDate and dailyNoteIdForDate use local calendar fields and validate strings', () => {
  const localMorning = new Date(2026, 0, 5, 0, 15, 0);
  assert.equal(formatLocalDate(localMorning), '2026-01-05');
  assert.equal(dailyNoteIdForDate(localMorning), 'daily/2026-01-05');
  assert.equal(dailyNoteTemplate(localMorning), '# 2026-01-05\n\n');
  assert.equal(isDailyNoteId('daily/2026-01-05'), true);
  assert.equal(isDailyNoteId('daily/2026-1-5'), false);
  assert.equal(isDailyNoteId('notes/2026-01-05'), false);
  assert.equal(parseDailyNoteDate('daily/2026-12-15'), '2026-12-15');
  assert.equal(parseDailyNoteDate('project/roadmap'), null);
  assert.equal(isTodayNoteId('daily/2026-01-05', localMorning), true);
  assert.equal(isTodayNoteId('daily/2026-01-04', localMorning), false);
  assert.throws(() => dailyNoteIdForDate('not-a-date'));
});

test('ensureDailyNote opens existing note without creating a duplicate', async () => {
  const existing = makeDoc({ content: '# 2026-12-15\n\nExisting notes\n' });
  let createCalls = 0;
  const client = {
    async read(id) {
      assert.equal(id, 'daily/2026-12-15');
      return existing;
    },
    async create() {
      createCalls += 1;
      throw new Error('should not create');
    },
  };

  const res = await ensureDailyNote(client, '2026-12-15');
  assert.equal(res.created, false);
  assert.equal(res.note.id, 'daily/2026-12-15');
  assert.equal(createCalls, 0);
});

test('ensureDailyNote recovers cleanly from notes_already_exists race condition', async () => {
  const racedDoc = makeDoc({ revision: 'rev-race', content: '# 2026-12-15\n\n- [ ] Raced\n' });
  let readCount = 0;
  const client = {
    async read(id) {
      assert.equal(id, 'daily/2026-12-15');
      readCount += 1;
      return readCount === 1 ? null : racedDoc;
    },
    async create() {
      throw new Error(
        'notes_already_exists: note `daily/2026-12-15` already exists; use NotePatch with expectedRevisions',
      );
    },
  };

  assert.equal(isNoteAlreadyExistsError(new Error('notes_already_exists: dup')), true);
  assert.equal(isNoteAlreadyExistsError({ diagnostic: 'notes_already_exists' }), true);
  assert.equal(isNoteAlreadyExistsError(new Error('network_timeout')), false);

  const res = await ensureDailyNote(client, '2026-12-15');
  assert.equal(res.created, false);
  assert.equal(res.note.revision, 'rev-race');
  assert.equal(readCount, 2);
});

test('ensureDailyNote rethrows non-conflict errors from create', async () => {
  const client = {
    async read() {
      return null;
    },
    async create() {
      throw new Error('disk_full');
    },
  };
  await assert.rejects(() => ensureDailyNote(client, '2026-12-15'), /disk_full/);
});

test('appendTaskToMarkdown preserves CRLF/LF, handles missing trailing newline, and flattens multiline input', () => {
  assert.equal(normalizeTaskText('  Line 1\r\nLine 2\nLine 3  '), 'Line 1 Line 2 Line 3');
  assert.equal(appendTaskToMarkdown('', 'Buy milk'), '- [ ] Buy milk\n');
  assert.equal(
    appendTaskToMarkdown('# 2026-12-15\n\n', 'Review PR'),
    '# 2026-12-15\n\n- [ ] Review PR\n',
  );
  assert.equal(
    appendTaskToMarkdown('# 2026-12-15', 'First item'),
    '# 2026-12-15\n- [ ] First item\n',
  );
  assert.equal(
    appendTaskToMarkdown('# 2026-12-15\r\n\r\n- [ ] One\r\n', 'Two'),
    '# 2026-12-15\r\n\r\n- [ ] One\r\n- [ ] Two\r\n',
  );
  assert.equal(
    appendTaskToMarkdown('# 2026-12-15\r\n- [ ] One', 'Two'),
    '# 2026-12-15\r\n- [ ] One\r\n- [ ] Two\r\n',
  );
  assert.equal(appendTaskToMarkdown('# 2026-12-15\n', '   \n  '), '# 2026-12-15\n');
});

test('appendDailyTask creates daily note if missing and retries once on optimistic-lock conflict', async () => {
  let doc = null;
  let editCalls = 0;

  const client = {
    async read(id) {
      return doc && doc.id === id ? doc : null;
    },
    async create(input) {
      doc = makeDoc({
        id: input.id,
        title: input.title,
        content: input.content,
        revision: 'rev-1',
      });
      return doc;
    },
    async edit(input) {
      editCalls += 1;
      if (editCalls === 1) {
        // Simulate concurrent writer adding another task first.
        doc = {
          ...doc,
          content: '# 2026-12-15\n\n- [ ] Concurrent item\n',
          revision: 'rev-2',
        };
        return { kind: 'conflict', current: doc };
      }
      assert.equal(input.expectedRevision, 'rev-2');
      doc = {
        ...doc,
        content: input.content,
        revision: 'rev-3',
      };
      return { kind: 'updated', note: doc };
    },
  };

  const updated = await appendDailyTask(client, 'Ship PR 1', '2026-12-15');
  assert.equal(editCalls, 2);
  assert.equal(updated.revision, 'rev-3');
  assert.equal(updated.content, '# 2026-12-15\n\n- [ ] Concurrent item\n- [ ] Ship PR 1\n');
  await assert.rejects(() => appendDailyTask(client, '   ', '2026-12-15'), /cannot be empty/);
});
