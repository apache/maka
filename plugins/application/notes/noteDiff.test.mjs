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
  buildStructuredQuoteLabel,
  computeLineHunks,
  locateSelectionLines,
  readSelectionBounds,
  revertHunkInMarkdown,
  revertHunksInMarkdown,
  shiftHunksAfterRevert,
} from './ui/noteDiff.ts';

test('readSelectionBounds normalizes ProseMirror anchor/head selections (forward, backward, collapsed)', () => {
  assert.deepEqual(readSelectionBounds({ type: 'text', anchor: 10, head: 24 }), {
    from: 10,
    to: 24,
    empty: false,
  });
  assert.deepEqual(readSelectionBounds({ type: 'text', anchor: 30, head: 12 }), {
    from: 12,
    to: 30,
    empty: false,
  });
  assert.deepEqual(readSelectionBounds({ type: 'text', anchor: 5, head: 5 }), {
    from: 5,
    to: 5,
    empty: true,
  });
  assert.deepEqual(readSelectionBounds(null), { from: 0, to: 0, empty: true });
});

test('buildStructuredQuoteLabel and locateSelectionLines produce precise anchors', () => {
  const md = [
    '# Spec',
    '',
    '## Storage',
    'First paragraph.',
    'Target line one.',
    'Target line two.',
    '',
    '## Render',
    'Footer.',
  ].join('\n');

  const range = locateSelectionLines(md, 'Target line one.\nTarget line two.');
  assert.deepEqual(range, { startLine: 5, endLine: 6 });

  const label = buildStructuredQuoteLabel({
    title: 'Note: Spec',
    uri: 'note://specs/arch',
    section: 'Storage',
    lineRange: range,
    revision: 'abcdef1234567890',
  });
  assert.equal(label, 'Note: Spec (note://specs/arch · §Storage · L5-L6 · rev:abcdef1234)');
});

test('computeLineHunks and revertHunkInMarkdown reject a single hunk while preserving others', () => {
  const before = [
    '# Title',
    '',
    'Paragraph A old.',
    '',
    'Middle unchanged.',
    '',
    'Paragraph B old.',
  ].join('\n');
  const after = [
    '# Title',
    '',
    'Paragraph A revised by agent.',
    '',
    'Middle unchanged.',
    '',
    'Paragraph B revised by agent.',
    'Extra bullet.',
  ].join('\n');

  const hunks = computeLineHunks(before, after);
  assert.equal(hunks.length, 2);

  const afterRevertingFirst = revertHunkInMarkdown(after, hunks[0]);
  assert.ok(afterRevertingFirst !== null);
  assert.ok(afterRevertingFirst.includes('Paragraph A old.'));
  assert.ok(afterRevertingFirst.includes('Paragraph B revised by agent.'));
  assert.ok(afterRevertingFirst.includes('Extra bullet.'));

  const shifted = shiftHunksAfterRevert(hunks, hunks[0]);
  const afterRevertingBoth = revertHunkInMarkdown(afterRevertingFirst, shifted[0]);
  assert.equal(afterRevertingBoth, before);

  // Context mismatch must return null rather than mutating an identical line elsewhere.
  const locallyEdited = [
    '# Title',
    '',
    'User rewrote paragraph A.',
    '',
    'Middle unchanged.',
    '',
    'Paragraph B revised by agent.',
    'Paragraph A revised by agent.',
  ].join('\n');
  assert.equal(revertHunkInMarkdown(locallyEdited, hunks[0]), null);
});

test('locateSelectionLines disambiguates duplicate text by section and rejects same-section ambiguity', () => {
  const md = ['# A', 'same sentence', '# B', 'same sentence', '# C', 'dup', 'dup'].join('\n');
  assert.deepEqual(locateSelectionLines(md, 'same sentence', 'B'), { startLine: 4, endLine: 4 });
  assert.equal(locateSelectionLines(md, 'same sentence'), null);
  assert.equal(locateSelectionLines(md, 'dup', 'C'), null);
});

test('a line-leading inline code span leaves the next section visible', () => {
  const md = '# A\nshared\n```a``b```\n# B\nshared';
  assert.deepEqual(locateSelectionLines(md, 'shared', 'B'), { startLine: 5, endLine: 5 });
});

test('computeLineHunks splits large 600-line docs via unique anchors instead of collapsing to one hunk', () => {
  const beforeLines = Array.from({ length: 600 }, (_, i) => `line-${i + 1}`);
  const afterLines = [...beforeLines];
  afterLines[0] = 'line-1-updated';
  afterLines[599] = 'line-600-updated';
  const hunks = computeLineHunks(beforeLines.join('\n'), afterLines.join('\n'));
  assert.equal(hunks.length, 2);
  assert.deepEqual(hunks[0].beforeLines, ['line-1']);
  assert.deepEqual(hunks[0].afterLines, ['line-1-updated']);
  assert.deepEqual(hunks[1].beforeLines, ['line-600']);
  assert.deepEqual(hunks[1].afterLines, ['line-600-updated']);
});

test('revertHunkInMarkdown never jumps to an identical checklist block elsewhere and revertHunksInMarkdown handles adjacent hunks', () => {
  const beforeChecklist = [
    '## First',
    'header',
    '- [ ] Check',
    'footer',
    '## Second',
    'header',
    '- [x] Check',
    'footer',
  ].join('\n');
  const afterChecklist = beforeChecklist.replace('- [ ] Check', '- [x] Check');
  const [hunk] = computeLineHunks(beforeChecklist, afterChecklist);
  const editedFirst = afterChecklist.replace('- [x] Check', '- [x] Check tomorrow');
  assert.equal(revertHunkInMarkdown(editedFirst, hunk), null);

  // Adjacent hunks separated by 1 shared line must both revert cleanly on the same snapshot.
  const adjBefore = ['a old', 'shared', 'b old'].join('\n');
  const adjAfter = ['a new', 'shared', 'b new'].join('\n');
  const adjHunks = computeLineHunks(adjBefore, adjAfter);
  assert.equal(adjHunks.length, 2);
  const batch = revertHunksInMarkdown(adjAfter, adjHunks);
  assert.equal(batch.failedHunks.length, 0);
  assert.equal(batch.markdown, adjBefore);

  // Adjacent paragraphs separated by a blank line: Undoing H1 and recomputing against the
  // preserved baseline refreshes H2's context so H2 can still be undone or merged with H3.
  const baseTwo = ['alpha', '', 'beta', '', 'gamma'].join('\n');
  const afterTwo = ['ALPHA', '', 'BETA', '', 'gamma'].join('\n');
  const twoHunks = computeLineHunks(baseTwo, afterTwo);
  assert.equal(twoHunks.length, 2);
  const afterUndoFirst = revertHunkInMarkdown(afterTwo, twoHunks[0]);
  assert.equal(afterUndoFirst, ['alpha', '', 'BETA', '', 'gamma'].join('\n'));
  const refreshed = computeLineHunks(baseTwo, afterUndoFirst);
  assert.equal(refreshed.length, 1);
  assert.equal(revertHunkInMarkdown(afterUndoFirst, refreshed[0]), baseTwo);
  const afterThird = ['alpha', '', 'BETA', '', 'GAMMA'].join('\n');
  const withThird = computeLineHunks(baseTwo, afterThird);
  assert.equal(withThird.length, 2);
});
