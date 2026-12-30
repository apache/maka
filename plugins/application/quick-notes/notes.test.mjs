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
  captureDraftsEqual,
  clearCaptureDraftIfUnchanged,
  collectUniqueNoteFolders,
  createEmptyCaptureDraft,
  DEFAULT_CAPTURE_FOLDER,
  hasCaptureDraftContent,
  MAX_NOTE_TITLE_LENGTH,
  normalizeCaptureFolder,
  parseCaptureTags,
  resolveInitialCaptureDraft,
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

test('normalizeCaptureFolder enforces Host Notes folder path rules against the 512-byte limit', () => {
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
  // Folder path up to 512 bytes is accepted by normalizeCaptureFolder; final ID check enforces 512 bytes total
  const folder480 = Array.from({ length: 4 }, () => 'a'.repeat(119)).join('/'); // 479 bytes
  assert.equal(normalizeCaptureFolder(folder480).valid, true);
  const folder513 = Array.from({ length: 5 }, () => 'a'.repeat(102)).join('/'); // 514 bytes
  assert.equal(normalizeCaptureFolder(folder513).valid, false);
  assert.equal(normalizeCaptureFolder('a/b/c/d/e/f/g/h').valid, false);
});

test('buildCapturedNotePayload enforces Host 512-byte ceiling on the final note ID directly', () => {
  // 479-byte folder + '/n-' (3) + token (14) = 496 <= 512 -> valid
  const folder479 = Array.from({ length: 4 }, () => 'a'.repeat(119)).join('/');
  const fits = buildCapturedNotePayload({
    title: 'Fits Within 512 Bytes',
    body: 'ok',
    folder: folder479,
    now: 1700000000000,
    randomSuffix: 'abc123',
  });
  assert.equal(fits.ok, true);

  // 503-byte folder + '/n-' (3) + token (14) = 520 > 512 -> rejected
  const folder503 = Array.from({ length: 4 }, () => 'a'.repeat(125)).join('/');
  const tooLong = buildCapturedNotePayload({
    title: 'Exceeds 512 Bytes',
    body: 'nope',
    folder: folder503,
    now: 1700000000000,
    randomSuffix: 'abc123',
  });
  assert.deepEqual(tooLong, { ok: false, error: 'invalid-folder' });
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
    body: '   \n\t  ',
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

test('buildCapturedNotePayload preserves Markdown leading indentation in code blocks, nested lists, and indented # lines', () => {
  const indentedCode = buildCapturedNotePayload({
    title: 'Indented Code',
    body: '\n    const x = 1;\n    const y = 2;\n\n',
  });
  assert.equal(indentedCode.ok, true);
  if (indentedCode.ok) {
    assert.equal(indentedCode.content, '# Indented Code\n\n    const x = 1;\n    const y = 2;\n');
  }

  const nestedList = buildCapturedNotePayload({
    title: 'Nested List',
    body: '  - nested item\n    - deeper item',
  });
  assert.equal(nestedList.ok, true);
  if (nestedList.ok) {
    assert.equal(nestedList.content, '# Nested List\n\n  - nested item\n    - deeper item\n');
  }

  // An indented '# Title' is an indented code block, not an H1 heading
  const indentedHash = buildCapturedNotePayload({
    title: 'Shell Snippet',
    body: '    # Shell Snippet\n    echo hi',
  });
  assert.equal(indentedHash.ok, true);
  if (indentedHash.ok) {
    assert.equal(indentedHash.content, '# Shell Snippet\n\n    # Shell Snippet\n    echo hi\n');
  }
});

test('buildCapturedNotePayload validates fields and emits shared frontmatter tags with optional folder', () => {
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
    tags: '#wiki, phase-1, yes, true, null, ~, #WIKI',
    now: 1700000000000,
    randomSuffix: 'abc123',
  });
  assert.equal(full.ok, true);
  if (full.ok) {
    assert.equal(full.folder, 'projects/wiki');
    assert.equal(full.id, `projects/wiki/n-${(1700000000000).toString(36)}abc123`);
    assert.deepEqual(full.tags, ['wiki', 'phase-1', 'yes', 'true', 'null', '~']);
    assert.equal(
      full.content,
      [
        '---',
        'tags: [wiki, phase-1, "yes", "true", "null", "~"]',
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

  // Body starting with matching unindented H1 is not double-prefixed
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

test('collectUniqueNoteFolders and suggestedCaptureFolders merge listed empty folders and rank by recency with inbox pinned first', () => {
  const summaries = [
    { id: 'root-note', updatedAt: 500 },
    { id: 'archive/old', updatedAt: 100 },
    { id: 'work/spec', updatedAt: 400 },
    { id: 'projects/wiki/page-1', updatedAt: 250 },
    { id: 'projects/wiki/page-2', updatedAt: 600 },
    { id: 'inbox/n-1', updatedAt: 999 },
    { id: 'daily/2026-12-30', updatedAt: 300 },
  ];
  const listedFolders = ['zebra-empty', 'alpha-empty', 'projects/wiki', 'inbox'];

  assert.deepEqual(collectUniqueNoteFolders(summaries, listedFolders), [
    'alpha-empty',
    'archive',
    'daily',
    'inbox',
    'projects/wiki',
    'work',
    'zebra-empty',
  ]);

  // inbox pinned first, then active folders by latest updatedAt desc: projects/wiki (600), work (400), daily (300)
  assert.deepEqual(suggestedCaptureFolders(summaries, listedFolders, 4), [
    'inbox',
    'projects/wiki',
    'work',
    'daily',
  ]);

  // With larger limit, empty listed folders follow active folders alphabetically
  assert.deepEqual(suggestedCaptureFolders(summaries, listedFolders, 8), [
    'inbox',
    'projects/wiki',
    'work',
    'daily',
    'archive',
    'alpha-empty',
    'zebra-empty',
  ]);

  // Empty vault still keeps inbox first and surfaces empty listed folders alphabetically
  assert.deepEqual(suggestedCaptureFolders([], ['zeta', 'alpha'], 4), ['inbox', 'alpha', 'zeta']);
  assert.deepEqual(suggestedCaptureFolders([], [], 4), ['inbox']);
});

test('capture draft lifecycle helpers preserve uncommitted drafts and seed only empty drafts', () => {
  const empty = createEmptyCaptureDraft();
  assert.equal(hasCaptureDraftContent(empty), false);

  const seeded = resolveInitialCaptureDraft(empty, '  Meeting Notes  ');
  assert.equal(seeded.title, 'Meeting Notes');
  assert.equal(seeded.folder, 'inbox');
  assert.equal(hasCaptureDraftContent(seeded), true);

  // Reopening with another title does not overwrite an uncommitted draft
  const preserved = resolveInitialCaptureDraft(
    { title: 'Existing Draft', body: 'Keep me', folder: 'work', tags: 'p1' },
    'Another Title',
  );
  assert.deepEqual(preserved, {
    title: 'Existing Draft',
    body: 'Keep me',
    folder: 'work',
    tags: 'p1',
  });

  // Changing folder away from inbox counts as draft content
  assert.equal(
    hasCaptureDraftContent({ title: '', body: '', folder: 'projects/wiki', tags: '' }),
    true,
  );
});

test('captureDraftsEqual and clearCaptureDraftIfUnchanged prevent wiping newer draft edits on late save completion', () => {
  const submitted = {
    title: 'First Note',
    body: 'Body v1',
    folder: 'inbox',
    tags: 'wiki',
  };
  assert.equal(captureDraftsEqual(submitted, { ...submitted }), true);
  assert.equal(captureDraftsEqual(submitted, { ...submitted, body: 'Body v2' }), false);

  // Unchanged draft is cleared back to empty default
  assert.deepEqual(
    clearCaptureDraftIfUnchanged({ ...submitted }, submitted),
    createEmptyCaptureDraft(),
  );

  // Modified draft is preserved intact (reference unchanged)
  const edited = { ...submitted, body: 'Body v1\nNew edit after reopen' };
  assert.strictEqual(clearCaptureDraftIfUnchanged(edited, submitted), edited);
});
