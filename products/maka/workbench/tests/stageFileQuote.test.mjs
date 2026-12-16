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
import { appendDistinctDraftQuotes } from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import { spreadsheetColumnName } from '../app/viewers/spreadsheet.ts';
import { parseCsvText } from '../app/viewers/csvParser.ts';
import {
  buildTableQuote,
  buildStageFileQuote,
  extractEditorSelection,
  tableQuoteSource,
  workbookRange,
} from '../app/stageFileQuote.ts';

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

const headers = ['A', 'B', 'C'];
const cell = (row, column) => ({ row, column });
const select = (start, end, order = [0, 1, 2]) =>
  workbookRange({ ...start, range: { start, end } }, headers, order);
const page = (rowOffset, rows) => ({
  version: '1',
  activeSheet: '明细',
  headers,
  rowOffset,
  rows,
  cellsTruncated: false,
});
const quote = (range, current, others = [], source = '销售.xlsx') =>
  buildTableQuote(range, { active: current, cached: others }, source, '预览值', '已截短');

test('workbook quotes use only visible sources and deduplicate identical excerpts', () => {
  const cells = select(cell(0, 0), cell(0, 0));
  const make = (title, path) => {
    const source = tableQuoteSource({ title, path }, 'Attachment');
    return quote(cells, page(0, [['same']]), [], source).quote;
  };
  const east = make('east/report.xlsx', { bytesBase64: 'ZWFzdA==' });
  const west = make('west/report.xlsx', { bytesBase64: 'd2VzdA==' });
  assert.match(east.text, /^east\/report\.xlsx · /);
  assert.match(west.text, /^west\/report\.xlsx · /);
  const external = (id) => {
    const absolute = '/private/' + id + '/report.xlsx';
    return make(absolute, { absolute });
  };
  const a = external('a');
  const b = external('b');
  assert.doesNotMatch(a.text, /private/);
  const first = make('report.xlsx', { attachment: { kind: 'uploaded', id: 'one' } });
  const second = make('report.xlsx', { attachment: { kind: 'uploaded', id: 'two' } });
  const room = make('report.xlsx', {
    attachment: { kind: 'room', messageId: 'internal', attachmentIndex: 0 },
  });
  const history = make('report.xlsx', {
    attachment: { kind: 'history', position: { kind: 'imported', snapshot: 'opaque' } },
  });
  assert.equal(a.label, 'A1 · 明细 · report.xlsx');
  assert.equal(a.text, 'report.xlsx · 明细 · A1 · 预览值\n1 ["same"]');
  assert.deepEqual(b, a);
  assert.equal(first.label, 'A1 · 明细 · report.xlsx · Attachment');
  assert.equal(first.text, 'report.xlsx · Attachment · 明细 · A1 · 预览值\n1 ["same"]');
  const all = [east, west, a, b, first, second, room, history];
  assert.deepEqual(appendDistinctDraftQuotes([east], all, []), [east, west, a, first]);
});

test('workbook selections use absolute rows and preserve the displayed order of original columns', () => {
  assert.equal(workbookRange(null, headers, [0, 1, 2]), null);
  assert.equal(workbookRange({ column: 1 }, headers, [0, 1, 2]), null);
  assert.equal(workbookRange({ row: 1 }, headers, [0, 1, 2]), null);
  assert.equal(workbookRange(cell(1249, 1), headers, null).address, 'B1250');
  assert.equal(select(cell(1251, 2), cell(1249, 1)).address, 'B1250:C1252');
  const moved = select(cell(98, 0), cell(97, 2), [2, 0, 1]);
  assert.equal(moved.address, 'C,A · 98–99');
  const active = page(98, [['new', 'untouched', '三']]);
  const cached = page(97, [
    ['A', 'skip', 'C'],
    ['old', 'skip', 'stale'],
  ]);
  const result = quote(moved, active, [cached]);
  assert.equal(result.kind, 'ready');
  assert.equal(
    result.quote.text,
    '销售.xlsx · 明细 · C,A · 98–99 · 预览值\n98 ["C","A"]\n99 ["三","new"]',
  );
  active.rows[0][2] = 'changed';
  assert.ok(result.quote.text.includes('三'));
  for (const other of [
    [],
    [{ ...cached, activeSheet: 'other' }],
    [{ ...cached, version: '2' }],
    [page(97, [['A']])],
  ]) {
    assert.equal(quote(moved, active, other).kind, 'missing');
  }
});

test('the entire UTF-8 workbook payload fits or is refused, including labels and warnings', () => {
  const range = select(cell(0, 0), cell(0, 0));
  const make = (value) => quote(range, { ...page(0, [[value]]), cellsTruncated: true });
  const base = Buffer.byteLength(make('').quote.text);
  const mixed = '💡' + '中'.repeat(1200);
  for (const bytes of [3999, 4000, 4001]) {
    const value = mixed + 'x'.repeat(bytes - base - Buffer.byteLength(mixed));
    const result = make(value);
    if (bytes > 4000) {
      assert.equal(result.kind, 'tooLarge');
      continue;
    }
    assert.equal(result.truncated, true);
    assert.equal(Buffer.byteLength(result.quote.text), bytes);
    assert.ok(result.quote.text.includes('已截短'));
    assert.ok(result.quote.text.includes(value));
  }
  assert.equal(quote(select(cell(0, 0), cell(19999, 2)), page(0, [])).kind, 'tooLarge');
});

test('quoted file, sheet and cell content cannot introduce Room mentions and values round-trip', () => {
  const mention = '[@Agent](maka://session/s1)';
  const values = [mention, '\n"quoted"\t\\😀', ''];
  const result = quote(
    select(cell(0, 0), cell(0, 2)),
    { ...page(0, [values]), activeSheet: mention },
    [],
    mention,
  );
  assert.equal(result.kind, 'ready');
  assert.ok(!result.quote.label.includes('[@'));
  assert.ok(!result.quote.text.includes('[@'));
  assert.ok(Buffer.byteLength(result.quote.label) <= 64);
  assert.deepEqual(JSON.parse(result.quote.text.split('\n')[1].slice(2)), values);
});

test('CSV begins at A1 and quotes selected headers exactly once, including blank cells', () => {
  const data = parseCsvText('Region,,Profit\nEast,001,-700\n');
  const cells = select(cell(0, 0), cell(1, 2));
  const result = buildTableQuote(cells, data, 'sales.csv', 'Preview values', 'Shortened');
  assert.equal(result.kind, 'ready');
  assert.equal(
    result.quote.text,
    'sales.csv · A1:C2 · Preview values\n1 ["Region","","Profit"]\n2 ["East","001","-700"]',
  );
  const only = parseCsvText('Region,Orders');
  const header = buildTableQuote(
    select(cell(0, 1), cell(0, 1)),
    only,
    'one.csv',
    'Preview values',
    'Shortened',
  );
  assert.equal(header.quote.text, 'one.csv · B1 · Preview values\n1 ["Orders"]');
});

test('table column letters continue after Z and use the original addresses after a move', () => {
  const letters = Array.from({ length: 200 }, (_, i) => spreadsheetColumnName(i));
  assert.deepEqual(letters.slice(25, 28), ['Z', 'AA', 'AB']);
  assert.equal(letters[199], 'GR');
  const start = cell(1, 25);
  const end = cell(2, 27);
  assert.equal(workbookRange({ ...start, range: { start, end } }, letters, null).address, 'Z2:AB3');
  assert.equal(
    workbookRange({ ...start, range: { start, end } }, letters, [25, 27, 26]).address,
    'Z,AB · 2–3',
  );
});

const csvSelection = (start, end, order) =>
  workbookRange(
    { ...start, range: { start, end } },
    order.map((_, i) => spreadsheetColumnName(i)),
    order,
  );

test('CSV and TSV quotes keep empty and whitespace headings when row 1 is implicit', () => {
  for (const delimiter of [',', '\t']) {
    const data = parseCsvText('A,,Column 2,  \nx,y,z,w'.replaceAll(',', delimiter), { delimiter });
    const quote = (row) =>
      buildTableQuote(
        csvSelection(cell(row, 1), cell(row, 3), [0, 1, 2, 3]),
        data,
        'sales',
        'Preview',
        'Shortened',
      ).quote.text;
    assert.equal(quote(0), 'sales · B1:D1 · Preview\n1 ["","Column 2","  "]');
    assert.equal(quote(1), 'sales · B2:D2 · ["","Column 2","  "] · Preview\n2 ["y","z","w"]');
  }
});

test('CSV quotes preserve logical rows, displayed headings and original columns after a move', () => {
  const data = parseCsvText('Name,Skip,,Name\n"two\nlines",secret,  ,001\nshort,hidden\n', {
    fileName: 'report.csv',
    emptyColumnTitle: (index) => `Column ${index + 1}`,
  });
  const order = [3, 0, 2, 1];
  const range = csvSelection(cell(2, 2), cell(1, 3), order);
  assert.deepEqual(range, csvSelection(cell(1, 3), cell(2, 2), order));
  const result = buildTableQuote(range, data, 'report.csv', '未保存预览值', '已截短');
  assert.equal(result.kind, 'ready');
  assert.equal(
    result.quote.text,
    'report.csv · D,A,C · 2–3 · ["Name","Name",""] · 未保存预览值\n2 ["001","two\\nlines","  "]\n3 ["","short",""]',
  );
  assert.ok(Buffer.byteLength(result.quote.label) <= 64);
  assert.equal(
    buildTableQuote(
      csvSelection(cell(1, 0), cell(3, 0), order),
      data,
      'report.csv',
      '预览值',
      '已截短',
    ).kind,
    'missing',
  );
});

test('CSV budgets include escaped headings and ignore shortened cells outside the quote', () => {
  const mention = '[@Agent](maka://session/s1)';
  const range = csvSelection(cell(1, 0), cell(1, 0), [0]);
  const make = (value) => {
    const data = parseCsvText(`${mention},Other\n${value},${'x'.repeat(17000)}`, {
      fileName: 'test.csv',
    });
    return buildTableQuote(range, data, '[file].csv', '预览值', '已截短');
  };
  const base = Buffer.byteLength(make('').quote.text);
  const mixed = mention + '💡中';
  const encoded = JSON.stringify(mixed).replaceAll('[', '\\u005b');
  for (const bytes of [3999, 4000, 4001]) {
    const value = mixed + 'x'.repeat(bytes - base - Buffer.byteLength(encoded) + 2);
    const result = make(value);
    if (bytes > 4000) {
      assert.equal(result.kind, 'tooLarge');
      continue;
    }
    assert.equal(result.truncated, false);
    assert.equal(Buffer.byteLength(result.quote.text), bytes);
    assert.ok(!result.quote.text.includes('[@'));
    assert.ok(!result.quote.label.includes('['));
    const [header, row] = result.quote.text.split('\n');
    assert.ok(header.endsWith(' · 预览值'));
    assert.deepEqual(JSON.parse(header.split(' · ')[2]), [mention]);
    assert.deepEqual(JSON.parse(row.slice(2)), [value]);
  }
  const data = parseCsvText('中'.repeat(1500) + ',B\nx,y');
  assert.equal(buildTableQuote(range, data, 'a.csv', '预览值', '已截短').kind, 'tooLarge');
});

test('CSV warnings follow quoted cells and headings in original columns and logical rows', () => {
  const data = parseCsvText('A,Heading,C\n"x\ny",b,abc…\nlast,b,abcdef\n', { maxFieldChars: 4 });
  const quote = (row, column, source = 'a.csv') =>
    buildTableQuote(
      csvSelection(cell(row, column), cell(row, column), [2, 0, 1]),
      data,
      source,
      'Preview',
      'Shortened',
    );
  assert.equal(quote(1, 2).quote.text, 'a.csv · C2 · ["C"] · Preview\n2 ["abc…"]');
  assert.equal(quote(1, 2).truncated, false);
  assert.equal(quote(2, 2).quote.text, 'a.csv · C3 · ["C"] · Preview · Shortened\n3 ["abc…"]');
  assert.equal(quote(0, 1).truncated, true);
  assert.equal(quote(1, 1).quote.text, 'a.csv · B2 · ["Hea…"] · Preview · Shortened\n2 ["b"]');
  const bytes = Buffer.byteLength(quote(1, 1, '').quote.text);
  assert.equal(quote(1, 1, 'x'.repeat(4000 - bytes)).kind, 'ready');
  assert.equal(quote(1, 1, 'x'.repeat(4001 - bytes)).kind, 'tooLarge');
});
