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
import { buildStageFileQuote, extractEditorSelection } from '../app/stageFileQuote.ts';

test('extractEditorSelection handles single-line, multi-line, backward, CRLF, and dedent', () => {
  const doc = 'line0\r\n    function alpha() {\r\n      return 42;\r\n    }\r\nline4';

  assert.equal(
    extractEditorSelection(doc, { anchor: { line: 1, column: 4 }, head: { line: 1, column: 4 } }),
    null,
  );
  assert.equal(
    extractEditorSelection(doc, { anchor: { line: 1, column: 0 }, head: { line: 1, column: 4 } }),
    null,
  );

  // Backward selection across lines 1..3 ending at col 0 of line 4 trims trailing line index to 3.
  const multi = extractEditorSelection(doc, {
    anchor: { line: 4, column: 0 },
    head: { line: 1, column: 0 },
  });
  assert.deepEqual(multi, {
    text: 'function alpha() {\n  return 42;\n}',
    startLine: 1,
    endLine: 3,
  });

  // Single-line slice.
  const single = extractEditorSelection(doc, {
    anchor: { line: 2, column: 6 },
    head: { line: 2, column: 16 },
  });
  assert.deepEqual(single, {
    text: 'return 42;',
    startLine: 2,
    endLine: 2,
  });
});

test('extractEditorSelection bounds UTF-8 byte length strictly within 4000 bytes', () => {
  const exactAscii = 'a'.repeat(4000);
  const exact = extractEditorSelection(exactAscii, {
    anchor: { line: 0, column: 0 },
    head: { line: 0, column: exactAscii.length },
  });
  assert.ok(exact);
  assert.equal(exact.text, exactAscii);
  assert.equal(Buffer.byteLength(exact.text, 'utf8'), 4000);

  const overAscii = 'a'.repeat(4001);
  const clampedAscii = extractEditorSelection(overAscii, {
    anchor: { line: 0, column: 0 },
    head: { line: 0, column: overAscii.length },
  });
  assert.ok(clampedAscii);
  assert.ok(clampedAscii.text.endsWith('…'));
  assert.ok(Buffer.byteLength(clampedAscii.text, 'utf8') <= 4000);

  const longCjk = '测试数据'.repeat(600);
  const extracted = extractEditorSelection(longCjk, {
    anchor: { line: 0, column: 0 },
    head: { line: 0, column: longCjk.length },
  });
  assert.ok(extracted);
  assert.ok(extracted.text.endsWith('…'));
  assert.ok(Buffer.byteLength(extracted.text, 'utf8') <= 4000);
});

test('buildStageFileQuote formats selection, workspace file, external file, and attachment quotes', () => {
  assert.deepEqual(
    buildStageFileQuote({
      fileRef: 'docs/plan.md',
      title: 'docs/plan.md',
      selection: { text: 'Stage preview', startLine: 4, endLine: 4 },
      fileLabel: 'File',
      attachmentLabel: 'Attachment',
    }),
    { label: 'docs/plan.md#L5', text: 'Stage preview' },
  );

  assert.deepEqual(
    buildStageFileQuote({
      fileRef: 'src/app.ts',
      title: 'src/app.ts',
      selection: { text: 'a\nb', startLine: 1, endLine: 3 },
      fileLabel: 'File',
      attachmentLabel: 'Attachment',
    }),
    { label: 'src/app.ts#L2-L4', text: 'a\nb' },
  );

  assert.deepEqual(
    buildStageFileQuote({
      fileRef: 'README.md',
      title: 'README.md',
      fileLabel: 'File',
      attachmentLabel: 'Attachment',
    }),
    { label: 'File', text: 'README.md' },
  );

  assert.deepEqual(
    buildStageFileQuote({
      fileRef: '/Users/alice/report.pdf',
      title: 'report.pdf',
      fileLabel: 'File',
      attachmentLabel: 'Attachment',
    }),
    { label: 'report.pdf', text: '/Users/alice/report.pdf' },
  );

  assert.deepEqual(
    buildStageFileQuote({
      fileRef: 'sales.csv',
      title: 'sales.csv',
      isAttachment: true,
      fileLabel: 'File',
      attachmentLabel: 'Attachment',
    }),
    { label: 'Attachment', text: 'sales.csv' },
  );
});
