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
import { fileQuote, prepareQuote } from '../app/draftQuotes.ts';
import { diffLines } from '../app/diffSelection.ts';

const diff = diffLines(
  '--- a/file\n+++ b/file\n@@ -10,3 +21,4 @@\n same\n-before\n+  after\n+你好\n tail\n@@ -90 +101 @@\n-last\n+end\n\\ No newline at end of file\n',
);

test('the default quote prefers the new file while navigation starts on the deletion', () => {
  const lines = diffLines('@@ -1 +1 @@\n-timeout = 10\n+timeout = 20');
  assert.equal(lines.snippet(lines.defaultQuote), 'timeout = 20');
  assert.equal(lines.snippet(lines.move(null, 1, false)!), 'timeout = 10');
});

test('arrows follow unified rows through a replacement', () => {
  const top = diff.move(null, 1, false)!;
  assert.equal(diff.move(top, -1, false), undefined);
  const deleted = diff.move(top, 1, false)!;
  assert.equal(diff.label(deleted), '11');
  assert.equal(diff.snippet(deleted), 'before');
  const added = diff.move(deleted, 1, false)!;
  assert.equal(diff.label(added), '22');
  assert.equal(diff.snippet(added), '  after');
});

test('Shift reverses at the anchor and never mixes the opposite side into a quote', () => {
  const anchor = diff.move(diff.defaultQuote, 1, false)!;
  const up = diff.move(anchor, -1, true)!;
  assert.equal(diff.headText(up), 'same');
  assert.equal(diff.label(up), '10-11');
  assert.equal(diff.snippet(up), 'same\nbefore');
  const back = diff.move(up, 1, true)!;
  assert.equal(diff.snippet(back), 'before');
  const down = diff.move(back, 1, true)!;
  assert.equal(diff.headText(down), 'tail');
  assert.equal(diff.snippet(down), 'before\ntail');
});

test('quotes and copy include all selected lines but not hidden gaps or EOF markers', () => {
  const range = { side: 'new', start: 1, end: 4 } as const;
  assert.equal(diff.label(range), '22-24,101');
  assert.equal(diff.snippet(range), '  after\n你好\ntail\nend');
});

test('deletion-only patches start on the old side and empty patches offer no line', () => {
  const deleted = diffLines('@@ -1,2 +0,0 @@\n-first\n-');
  assert.equal(deleted.snippet(deleted.defaultQuote), 'first');
  const both = deleted.move(deleted.defaultQuote, 1, true)!;
  assert.equal(deleted.snippet(both), 'first\n');
  assert.equal(deleted.move(both, 1, true), undefined);
  assert.equal(diffLines('Binary files differ').defaultQuote, undefined);
});

test('a selected range keeps its indentation in the outgoing quote reference', () => {
  const lines = diffLines('@@ -1 +1,3 @@\n context\n+    a = 1\n+    b = 2');
  const range = { side: 'new', start: 1, end: 2 } as const;
  const quote = fileQuote('demo.py', lines.label(range), {
    side: range.side,
    text: lines.snippet(range),
  });
  assert.equal(quote.sourceKey, 'file:new:demo.py:2-3');
  assert.deepEqual(prepareQuote(quote.reference), {
    label: 'demo.py:2-3',
    text: '    a = 1\n    b = 2',
  });
  assert.equal(prepareQuote({ text: '\t\n' }), undefined);
  assert.equal(fileQuote('demo.py', 4, { side: 'old', text: '  ' }).reference.text, 'demo.py:4');
});

test('reveal follows the moving file line across a hunk gap in both directions', () => {
  const last = diff.move({ side: 'new', anchor: 3, start: 3, end: 3 }, 1, true)!;
  assert.equal(diff.revealLine(last), 100);
  const up = diff.move({ side: 'old', anchor: 3, start: 3, end: 3 }, -1, true)!;
  assert.equal(diff.revealLine(up), 11);
  assert.equal(diff.revealLine(diff.move(up, 1, true)!), 89);
});
