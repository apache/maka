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
  buildCapturedNotePayload,
  collectUniqueNoteFolders,
  DEFAULT_CAPTURE_FOLDER,
  MAX_NOTE_TITLE_LENGTH,
  normalizeCaptureFolder,
  parseCaptureTags,
  suggestedCaptureFolders,
} from './notes.ts';

test('parseCaptureTags cleans, splits, and deduplicates tags case-insensitively', () => {
  assert.deepEqual(parseCaptureTags(' #wiki,  design; #Wiki\nproduct  #ops '), [
    'wiki',
    'design',
    'product',
    'ops',
  ]);
  assert.deepEqual(parseCaptureTags('   , ; #  '), []);
});

test('normalizeCaptureFolder enforces Host Notes folder path rules including UTF-8 byte bounds', () => {
  assert.deepEqual(normalizeCaptureFolder(''), { folder: null, valid: true });
  assert.deepEqual(normalizeCaptureFolder('  /projects/wiki/  '), {
    folder: 'projects/wiki',
    valid: true,
  });
  assert.equal(normalizeCaptureFolder('assets/sub').valid, false);
  assert.equal(normalizeCaptureFolder('Assets/sub').valid, false);
  assert.equal(normalizeCaptureFolder('../escape').valid, false);
  assert.equal(normalizeCaptureFolder('.hidden/folder').valid, false);
  assert.equal(normalizeCaptureFolder('trailing./folder').valid, false);
  assert.equal(normalizeCaptureFolder('folder/trailing.').valid, false);
  assert.equal(normalizeCaptureFolder('bad\x7fctrl').valid, false);
  // 43 CJK chars = 129 UTF-8 bytes (> 128 byte Rust validate_segment limit)
  assert.equal(normalizeCaptureFolder('中'.repeat(43)).valid, false);
  assert.equal(normalizeCaptureFolder('中'.repeat(42)).valid, true);
  // 4 segments of 42 CJK chars = 4 * 126 + 3 = 507 UTF-8 bytes (> 470-byte folder headroom)
  assert.equal(
    normalizeCaptureFolder(Array.from({ length: 4 }, () => '中'.repeat(42)).join('/')).valid,
    false,
  );
  assert.equal(normalizeCaptureFolder('a/b/c/d/e/f/g/h').valid, false);
});

test('buildCapturedNotePayload defaults blank folders to inbox/ with unique IDs', () => {
  const first = buildCapturedNotePayload({
    title: 'Quick Thought',
    body: 'Capture body into inbox.',
  });
  const second = buildCapturedNotePayload({
    title: 'Quick Thought',
    body: 'Another note with the same title.',
  });
  assert.equal(first.ok, true);
  assert.equal(second.ok, true);
  if (first.ok && second.ok) {
    assert.equal(first.folder, DEFAULT_CAPTURE_FOLDER);
    assert.equal(first.folder, 'inbox');
    assert.match(first.id, /^inbox\/n-[a-z0-9]+$/);
    assert.notEqual(first.id, second.id);
    assert.deepEqual(first.tags, []);
    assert.equal(first.content, '# Quick Thought\n\nCapture body into inbox.\n');
  }

  // Whitespace-only or slash-only folder also falls back to inbox/
  const blankFolder = buildCapturedNotePayload({
    title: 'Blank Folder Fallback',
    body: '',
    folder: '   /   ',
    now: 1700000000000,
    randomSuffix: 'xyz999',
  });
  assert.equal(blankFolder.ok, true);
  if (blankFolder.ok) {
    assert.equal(blankFolder.folder, 'inbox');
    assert.equal(blankFolder.id, `inbox/n-${(1700000000000).toString(36)}xyz999`);
    assert.equal(blankFolder.content, '# Blank Folder Fallback\n\n');
  }
});

test('buildCapturedNotePayload validates fields and emits structured Markdown with optional folder and tags', () => {
  assert.deepEqual(buildCapturedNotePayload({ title: '   ', body: 'hi' }), {
    ok: false,
    error: 'empty-title',
  });
  assert.deepEqual(
    buildCapturedNotePayload({ title: 'x'.repeat(MAX_NOTE_TITLE_LENGTH + 1), body: '' }),
    { ok: false, error: 'title-too-long' },
  );
  assert.deepEqual(buildCapturedNotePayload({ title: 'Valid', body: '', folder: 'assets/nope' }), {
    ok: false,
    error: 'invalid-folder',
  });

  const full = buildCapturedNotePayload({
    title: 'Phase 1 Notes',
    body: '## Goals\n- Ship capture\n- Keep inbox clean',
    folder: '/projects/wiki/',
    tags: '#wiki, phase-1, yes, y, n, .inf, -.inf, .nan, #WIKI',
    now: 1700000000000,
    randomSuffix: 'abc123',
  });
  assert.equal(full.ok, true);
  if (full.ok) {
    assert.equal(full.folder, 'projects/wiki');
    assert.equal(full.id, `projects/wiki/n-${(1700000000000).toString(36)}abc123`);
    assert.deepEqual(full.tags, ['wiki', 'phase-1', 'yes', 'y', 'n', '.inf', '-.inf', '.nan']);
    assert.equal(
      full.content,
      [
        '---',
        'tags:',
        '  - wiki',
        '  - phase-1',
        '  - "yes"',
        '  - "y"',
        '  - "n"',
        '  - ".inf"',
        '  - "-.inf"',
        '  - ".nan"',
        '---',
        '',
        '# Phase 1 Notes',
        '',
        '## Goals',
        '- Ship capture',
        '- Keep inbox clean',
        '',
      ].join('\n'),
    );
  }

  // Body starting with matching H1 is not double-prefixed
  const matchingH1 = buildCapturedNotePayload({
    title: 'Custom Heading',
    body: '# Custom Heading\n\nParagraph.',
  });
  assert.equal(matchingH1.ok, true);
  if (matchingH1.ok) {
    assert.equal(matchingH1.content, '# Custom Heading\n\nParagraph.\n');
  }

  // Body starting with a different H1 preserves the explicit title heading
  const differentH1 = buildCapturedNotePayload({
    title: 'Release Notes',
    body: '# Overview\n\nDetails.',
  });
  assert.equal(differentH1.ok, true);
  if (differentH1.ok) {
    assert.equal(differentH1.content, '# Release Notes\n\n# Overview\n\nDetails.\n');
  }
});

test('collectUniqueNoteFolders and suggestedCaptureFolders order folders with inbox pinned first', () => {
  const unique = collectUniqueNoteFolders([
    { id: 'root-note' },
    { id: 'projects/wiki/page-1' },
    { id: 'daily/2026-12-30' },
    { id: 'inbox/n-1' },
    { id: 'projects/wiki/page-2' },
  ]);
  assert.deepEqual(unique, ['daily', 'inbox', 'projects/wiki']);
  assert.deepEqual(suggestedCaptureFolders(unique, 4), ['inbox', 'daily', 'projects/wiki']);
  assert.deepEqual(suggestedCaptureFolders([], 4), ['inbox']);
});
