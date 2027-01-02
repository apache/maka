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
  appendDistinctDraftQuotes,
  appendDraftQuote,
} from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import { spreadsheetColumnName } from '../app/viewers/spreadsheet.ts';
import { parseCsvText } from '../app/viewers/csvParser.ts';
import {
  buildDocxQuote,
  buildPdfQuote,
  docxQuoteRanges,
  docxTextMap,
  buildTableQuote,
  buildStageFileQuote,
  extractEditorSelection,
  selectionQuoteSource,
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

test('moving and reversing a selection follows current source text across line endings', () => {
  const forward = { anchor: { line: 1, column: 0 }, head: { line: 2, column: 0 } };
  const backward = { anchor: forward.head, head: forward.anchor };
  const cache = {};
  for (const separator of ['\r', '\r\n', '\n']) {
    for (const word of ['first', 'other']) {
      const source = ['top', '  ' + word, 'end'].join(separator);
      for (const selection of [forward, backward]) {
        assert.deepEqual(extractEditorSelection(source, selection, cache), {
          text: word,
          startLine: 1,
          endLine: 1,
        });
      }
    }
  }
  assert.equal(extractEditorSelection('', undefined, cache), null);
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
    const source = selectionQuoteSource({ title, path }, 'Attachment');
    return quote(cells, page(0, [['same']]), [], source).quote;
  };
  const east = make('east/report.xlsx', { bytesBase64: 'ZWFzdA==' });
  const west = make('west/report.xlsx', { bytesBase64: 'd2VzdA==' });
  assert.equal(east.label, 'A1 · 明细 · east/report.xlsx');
  assert.equal(west.label, 'A1 · 明细 · west/report.xlsx');
  assert.equal(east.text, west.text);
  const external = (id) => {
    const absolute = '/private/' + id + '/report.xlsx';
    return make(absolute, { absolute });
  };
  const a = external('a');
  const b = external('b');
  assert.equal(a.text, east.text);
  const first = make('report.xlsx', { attachment: { kind: 'uploaded', id: 'one' } });
  const second = make('report.xlsx', { attachment: { kind: 'uploaded', id: 'two' } });
  const room = make('report.xlsx', {
    attachment: { kind: 'room', messageId: 'internal', attachmentIndex: 0 },
  });
  const history = make('report.xlsx', {
    attachment: { kind: 'history', position: { kind: 'imported', snapshot: 'opaque' } },
  });
  assert.equal(a.label, 'A1 · 明细 · report.xlsx');
  assert.equal(a.text, '明细 · A1 · 预览值\n1 ["same"]');
  assert.deepEqual(b, a);
  assert.equal(first.label, 'A1 · 明细 · report.xlsx · Attachment');
  assert.equal(first.text, a.text);
  const all = [east, west, a, b, first, second, room, history];
  assert.deepEqual(appendDistinctDraftQuotes([east], all, []), [east, west, a, first]);
});

test('table file names belong to the label and never consume the excerpt budget', () => {
  const range = select(cell(0, 0), cell(0, 0));
  const source = '报表'.repeat(30);
  const make = (file) =>
    buildTableQuote(range, parseCsvText('sales.csv,2'), file, 'Preview', 'Shortened');
  const csv = make('sales.csv');
  assert.deepEqual(csv.quote, { label: 'A1 · sales.csv', text: 'A1 · Preview\n1 ["sales.csv"]' });
  const long = make(source + '.csv');
  assert.equal(long.quote.text, csv.quote.text);
  assert.match(long.quote.label, /^报表.*…\.csv · [0-9a-f]{8}$/);
  assert.ok(Buffer.byteLength(long.quote.label) <= 64);
  const revision = make(source + '修订.csv');
  assert.deepEqual(appendDraftQuote([long.quote], revision.quote, []), [
    long.quote,
    revision.quote,
  ]);

  const sheet = { ...page(0, [['same']]), activeSheet: source };
  const east = quote(range, sheet, [], 'east.xlsx').quote;
  const west = quote(range, sheet, [], 'west.xlsx').quote;
  assert.equal(east.text, west.text);
  assert.equal(east.label, 'east.xlsx');
  assert.equal(west.label, 'west.xlsx');
  assert.deepEqual(appendDistinctDraftQuotes([east], [west], []), [east, west]);
});

test('long workspace paths keep equal table excerpts distinct in a draft', () => {
  const range = select(cell(0, 0), cell(0, 0));
  const folder = '年度销售汇总📈/'.repeat(5);
  for (const [extension, table] of [
    ['xlsx', { active: page(0, [['100']]), cached: [] }],
    ['csv', parseCsvText('100,200')],
    ['tsv', parseCsvText('100\t200', { fileName: 'sales.tsv' })],
  ]) {
    const make = (path) => {
      const title = `${path}/销售.${extension}`;
      const source = selectionQuoteSource(
        { title, path: { bytesBase64: Buffer.from(title).toString('base64') } },
        'Attachment',
      );
      const result = buildTableQuote(range, table, source, 'Preview', 'Shortened');
      assert.equal(result.kind, 'ready');
      assert.ok(Buffer.byteLength(result.quote.label) <= 64);
      assert.ok(!result.quote.text.includes('销售'));
      return result.quote;
    };
    const east = make(folder + 'east');
    const west = make(folder + 'west');
    assert.ok(east.label.includes('/east/销售.' + extension));
    assert.ok(west.label.includes('/west/销售.' + extension));
    assert.equal(east.text, west.text);
    const repeated = make(folder + 'east');
    assert.deepEqual(appendDistinctDraftQuotes([east], [west, repeated], []), [east, west]);
    assert.deepEqual(appendDraftQuote([east], west, []), [east, west]);
    assert.deepEqual(appendDraftQuote([east, west], repeated, []), [east, west]);

    const first = make('east/' + folder + 'archive');
    const second = make('west/' + folder + 'archive');
    assert.deepEqual(appendDistinctDraftQuotes([first], [second], []), [first, second]);
  }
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
  assert.equal(result.quote.text, '明细 · C,A · 98–99 · 预览值\n98 ["C","A"]\n99 ["三","new"]');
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

test('the entire UTF-8 workbook excerpt fits or is refused, including sheet, range and warnings', () => {
  const range = select(cell(0, 0), cell(0, 0));
  const make = (value, file) =>
    quote(range, { ...page(0, [[value]]), cellsTruncated: true }, [], file);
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
    assert.equal(make(value, '明细'.repeat(30) + '.xlsx').quote.text, result.quote.text);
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
    'A1:C2 · Preview values\n1 ["Region","","Profit"]\n2 ["East","001","-700"]',
  );
  const only = parseCsvText('Region,Orders');
  const header = buildTableQuote(
    select(cell(0, 1), cell(0, 1)),
    only,
    'one.csv',
    'Preview values',
    'Shortened',
  );
  assert.equal(header.quote.label, 'B1 · one.csv');
  assert.equal(header.quote.text, 'B1 · Preview values\n1 ["Orders"]');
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
    assert.equal(quote(0), 'B1:D1 · Preview\n1 ["","Column 2","  "]');
    assert.equal(quote(1), 'B2:D2 · ["","Column 2","  "] · Preview\n2 ["y","z","w"]');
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
    'D,A,C · 2–3 · ["Name","Name",""] · 未保存预览值\n2 ["001","two\\nlines","  "]\n3 ["","short",""]',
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
    assert.deepEqual(JSON.parse(header.split(' · ')[1]), [mention]);
    assert.deepEqual(JSON.parse(row.slice(2)), [value]);
  }
  const data = parseCsvText('中'.repeat(1500) + ',B\nx,y');
  assert.equal(buildTableQuote(range, data, 'a.csv', '预览值', '已截短').kind, 'tooLarge');
});

test('CSV warnings follow quoted cells and headings in original columns and logical rows', () => {
  const data = parseCsvText('A,Heading,C\n"x\ny",b,abc…\nlast,b,abcdef\n', { maxFieldChars: 4 });
  const quote = (row, column, warning = 'Shortened') =>
    buildTableQuote(
      csvSelection(cell(row, column), cell(row, column), [2, 0, 1]),
      data,
      'a.csv',
      'Preview',
      warning,
    );
  assert.equal(quote(1, 2).quote.text, 'C2 · ["C"] · Preview\n2 ["abc…"]');
  assert.equal(quote(1, 2).truncated, false);
  assert.equal(quote(2, 2).quote.text, 'C3 · ["C"] · Preview · Shortened\n3 ["abc…"]');
  assert.equal(quote(0, 1).truncated, true);
  assert.equal(quote(1, 1).quote.text, 'B2 · ["Hea…"] · Preview · Shortened\n2 ["b"]');
  const bytes = Buffer.byteLength(quote(1, 1, '').quote.text);
  assert.equal(quote(1, 1, 'x'.repeat(4000 - bytes)).kind, 'ready');
  assert.equal(quote(1, 1, 'x'.repeat(4001 - bytes)).kind, 'tooLarge');
});

test('DOCX quotes keep the original selection separate from the file name', () => {
  const source = '合同 [修订版] 📄.docx';
  const text =
    '  金额\t"250"\\u005b\n\n[@Other](maka://root/r/session/s2) [@Reviewer](maka://role/reviewer) 😀 ';
  const bytes = Buffer.byteLength(text);
  for (const budget of [3999, 4000, 4001]) {
    const passage = text + 'x'.repeat(budget - bytes);
    const quote = buildDocxQuote(source, passage);
    if (budget > 4000) {
      assert.equal(quote, null);
      continue;
    }
    assert.deepEqual(quote, { label: source, text: passage });
    assert.equal(Buffer.byteLength(quote.text), budget);
  }
  assert.equal(buildDocxQuote(source, '\n  '), null);
  assert.equal(buildDocxQuote('合同\n2026.docx', text).label, '合同 2026.docx');
  const longName = '文'.repeat(22) + '.DOCX';
  assert.deepEqual(buildDocxQuote(longName, text), {
    label: '文'.repeat(18) + '….DOCX',
    text,
  });
  assert.equal(buildDocxQuote('x'.repeat(59) + '.docx', text).label, 'x'.repeat(59) + '.docx');
});

test('DOCX marks bind to UTF-16 copy positions, including a visible title and repeated prose', () => {
  const title = '合同 📄';
  const paragraph = { type: 'paragraph', content: [] };
  const body = '退费😀。\n\n退费😀。';
  const map = docxTextMap(title, ['退费😀。', '退费😀。'], [paragraph, paragraph]);
  const text = '退费😀';
  const start = title.length + 2 + body.lastIndexOf(text);
  assert.deepEqual(docxQuoteRanges(map, { text, start, firstBlock: 0 }), {
    title: [],
    body: [{ start: 7, end: 11 }],
  });
  assert.deepEqual(
    docxQuoteRanges(map, { text: title + '\n\n' + text, start: 0, firstBlock: 0, lastBlock: 0 }),
    {
      title: [{ start: 0, end: title.length }],
      body: [{ start: 0, end: text.length }],
    },
  );
  for (const from of [undefined, -1, 1.5, start - 1, start + 1]) {
    assert.deepEqual(docxQuoteRanges(map, { text, start: from, firstBlock: 0 }), {
      title: [],
      body: [],
    });
  }
  const list = docxTextMap('', ['a', 'a'], [{ type: 'list' }, paragraph]);
  assert.deepEqual(docxQuoteRanges(list, { text: 'a', start: 3, firstBlock: 0 }), {
    title: [],
    body: [],
  });
});

test('DOCX can quote the fixed title even when the visible body changes', () => {
  const text = 'Agreement\nClauses summary';
  const title = text + '\nPart'.repeat(24);
  const map = docxTextMap(title, ['Body'], [{ type: 'paragraph', content: [] }]);
  for (const start of [0, title.lastIndexOf('Part\nPart')]) {
    const passage = start ? 'Part\nPart' : text;
    for (const window of [
      {},
      { webWindow: 'recycled' },
      { webWindow: 'recycled', firstBlock: 0, lastBlock: 0 },
    ]) {
      assert.deepEqual(docxQuoteRanges(map, { start, text: passage, ...window }), {
        title: [{ start, end: start + passage.length }],
        body: [],
      });
    }
  }
  assert.equal(docxQuoteRanges(map, { start: 1, text }), null);
  assert.equal(docxQuoteRanges(map, { start: 0, text: title + '\n\nBody' }), null);
  const changed = { firstBlock: 0, lastBlock: 0, webWindow: 'recycled' };
  for (const selection of [
    { start: 1, text },
    { start: 0, text: title + '\n\nBody' },
    { start: title.length + 2, text: 'Body' },
  ]) {
    assert.equal(docxQuoteRanges(map, { ...changed, ...selection }), null);
  }
  for (const suffix of ['\n', '\uFFFC', ' \nDraft']) {
    const clipped = docxTextMap(title + suffix, ['Body'], [{ type: 'paragraph', content: [] }]);
    assert.deepEqual(docxQuoteRanges(clipped, { start: 0, text }), { title: [], body: [] });
    assert.deepEqual(docxQuoteRanges(clipped, { ...changed, start: 0, text }), {
      title: [],
      body: [],
    });
    const shifted = docxTextMap(suffix + title, ['Body'], [{ type: 'paragraph', content: [] }]);
    assert.equal(docxQuoteRanges(shifted, { ...changed, start: suffix.length, text }), null);
  }
});

test('DOCX keeps block boundaries through empty lines inside a code sample', () => {
  const paragraph = { type: 'paragraph', content: [] };
  const blocks = [paragraph, paragraph, { type: 'codeBlock' }, paragraph];
  const map = docxTextMap('Title', ['A', 'B', 'foo\n\nbar', 'C'], blocks);
  assert.equal(map.plain, 'Title\n\nA\n\nB\n\nfoo\n\nbar\n\nC');
  assert.deepEqual(
    docxQuoteRanges(map, {
      text: 'A\n\nB',
      anchor: { key: '0', offset: 0 },
      focus: { key: '1', offset: 1 },
      firstBlock: 0,
      lastBlock: 1,
    }).body,
    [{ start: 0, end: 4 }],
  );
  assert.deepEqual(
    docxQuoteRanges(map, {
      text: 'C',
      anchor: { key: '3', offset: 0 },
      focus: { key: '3', offset: 1 },
    }).body,
    [{ start: 16, end: 17 }],
  );
  assert.equal(
    docxQuoteRanges(map, {
      text: 'Title\n\nC',
      start: 0,
      firstBlock: 3,
      lastBlock: 3,
      webWindow: 'stable',
    }),
    null,
  );
});

test('DOCX keeps document offsets when the terminal skips horizontal rules', () => {
  const paragraph = { type: 'paragraph', content: [] };
  const blocks = [paragraph, { type: 'rule' }, paragraph, paragraph];
  const body = ['A', '', 'Same example 1', 'Same example 2'];
  for (const terminal of [true, false]) {
    const key = terminal ? '2' : '3';
    const ranges = docxQuoteRanges(docxTextMap('', body, blocks, terminal), {
      anchor: { key, offset: 0 },
      focus: { key, offset: 12 },
      text: 'Same example',
    });
    assert.deepEqual(ranges.body, [{ start: 21, end: 33 }]);
  }
});

test('DOCX only trusts an unlocated multiline copy in its visible window', () => {
  const paragraph = { type: 'paragraph', content: [] };
  const lines = ['A', 'C', 'A', 'B', 'C', 'D'];
  const map = docxTextMap(
    '',
    lines,
    lines.map(() => paragraph),
  );
  const selection = { firstBlock: 2, lastBlock: 4, start: 0 };
  assert.equal(docxQuoteRanges(map, { ...selection, text: 'A\nC' }), null);
  assert.equal(docxQuoteRanges(map, { ...selection, text: 'A\nB', webWindow: 'recycled' }), null);
  assert.deepEqual(docxQuoteRanges(map, { ...selection, text: 'A\nB' }), { title: [], body: [] });
  const mixed = docxTextMap('', ['A', 'B', 'C'], [paragraph, { type: 'blockquote' }, paragraph]);
  const across = {
    text: 'A\n\nB',
    anchor: { key: '0', offset: 0 },
    focus: { key: '1', offset: 1 },
    firstBlock: 0,
    lastBlock: 1,
  };
  assert.deepEqual(docxQuoteRanges(mixed, across), { title: [], body: [] });
  assert.equal(docxQuoteRanges(mixed, { ...across, firstBlock: 1 }), null);
});

test('DOCX keeps the excerpt but hides partial terminal highlights across headings', () => {
  const lines = ['Terms', 'Renewal', 'Client must pay'];
  const blocks = lines.map((text, i) => ({
    ...(i === 1 ? { type: 'heading', level: 2 } : { type: 'paragraph' }),
    content: [{ type: 'text', text }],
  }));
  const end = { key: '2', offset: lines[2].length };
  const length = lines.join('\n\n').length;
  for (const terminal of [false, true]) {
    const map = docxTextMap('', lines, blocks, terminal);
    for (const i of [0, 1, 2]) {
      const start = { key: String(i), offset: 0 };
      const text = lines.slice(i).join('\n\n');
      for (const [anchor, focus] of [
        [start, end],
        [end, start],
      ]) {
        assert.deepEqual(docxQuoteRanges(map, { text, anchor, focus }), {
          title: [],
          body: terminal && i < 2 ? [] : [{ start: length - text.length, end: length }],
        });
      }
    }
    assert.equal(
      docxQuoteRanges(map, {
        text: 'Terms\n\nClient must pay',
        anchor: { key: '0', offset: 0 },
        focus: end,
      }),
      null,
    );
  }
});

test('DOCX does not partially highlight amounts skipped by the text renderer', () => {
  const text = 'Pay 250 USD';
  const name = { type: 'text', text: 'Pay ' };
  const currency = { type: 'text', text: ' USD' };
  const amount = { type: 'text', text: '250' };
  const ranges = (value) =>
    docxQuoteRanges(
      docxTextMap('', [text], [{ type: 'paragraph', content: [name, value, currency] }]),
      { text, start: 0, firstBlock: 0, lastBlock: 0 },
    );
  assert.deepEqual(ranges({ type: 'code', code: '250' }).body, []);
  assert.deepEqual(ranges({ type: 'strong', content: [amount] }).body, [
    { start: 0, end: text.length },
  ]);
});

test('DOCX skips ambiguous copy offsets after object placeholders but keeps independent row keys', () => {
  const paragraph = { type: 'paragraph', content: [] };
  const title = 'Cost ' + '\uFFFC'.repeat(4) + ' 250 250 end';
  const body = '250 250';
  const amount = { text: '250', firstBlock: 0, lastBlock: 1 };
  const none = { title: [], body: [] };
  const titled = docxTextMap(title, [body], [paragraph]);
  assert.deepEqual(docxQuoteRanges(titled, { ...amount, start: 10 }), none);
  const map = docxTextMap('', [title, body], [paragraph, paragraph]);
  const selection = (key, offset) => ({
    ...amount,
    anchor: { key, offset },
    focus: { key, offset: offset + 3 },
  });
  assert.deepEqual(docxQuoteRanges(map, selection('0', 10)), none);
  const start = title.length + 2;
  for (const doc of [map, titled]) {
    assert.deepEqual(docxQuoteRanges(doc, { ...amount, start }), none);
  }
  assert.deepEqual(docxQuoteRanges(map, selection('1', 4)).body, [
    { start: start + 4, end: start + 7 },
  ]);
  assert.deepEqual(docxQuoteRanges(titled, selection('0', 4)).body, [{ start: 4, end: 7 }]);
});

test('DOCX does not shift a repeated value past a shortened Web title or paragraph', () => {
  const paragraph = { type: 'paragraph', content: [] };
  const body = 'Cost: 250 250 250 250 250';
  const pick = { text: '250', start: 'Q4\nDraft\n\n'.length + 14, firstBlock: 0, lastBlock: 1 };
  for (const gap of ['', '    ', '\t\t\t\t', '        ']) {
    const prefix = 'Q4' + gap + '\nDraft';
    const titled = docxTextMap(prefix, [body], [paragraph]);
    const embedded = docxTextMap('', [prefix, body], [paragraph, paragraph]);
    assert.deepEqual(
      docxQuoteRanges(titled, { ...pick, lastBlock: 0 }).body,
      gap ? [] : [{ start: 14, end: 17 }],
    );
    assert.deepEqual(docxQuoteRanges(embedded, pick).body, gap ? [] : [{ start: 24, end: 27 }]);
    assert.deepEqual(
      docxQuoteRanges(titled, {
        text: '250',
        anchor: { key: '0', offset: 14 },
        focus: { key: '0', offset: 17 },
      }).body,
      [{ start: 14, end: 17 }],
    );
  }
});

test('DOCX does not count a final title break twice before repeated digits', () => {
  const body = 'Cost: 11111111111111111111';
  const prefix = 'Q'.repeat(511);
  const pick = { text: '1111', start: prefix.length + 2 + 10, firstBlock: 0, lastBlock: 0 };
  const map = (title) => docxTextMap(title, [body], [{ type: 'paragraph', content: [] }]);
  assert.deepEqual(docxQuoteRanges(map(prefix), pick).body, [{ start: 10, end: 14 }]);
  assert.deepEqual(docxQuoteRanges(map(prefix + '\n'), pick).body, []);
});

test('DOCX keeps terminal table chrome out of repeated amount offsets', () => {
  const table = 'Rate\tDue\n1212121212121212\t0';
  const blocks = [
    { type: 'table', head: [{ content: [] }, { content: [] }] },
    { type: 'paragraph', content: [] },
  ];
  const range = (key, offset) => ({
    text: '12',
    anchor: { key, offset },
    focus: { key, offset: offset + 2 },
  });
  for (const terminal of [true, false]) {
    const map = docxTextMap('', [table, '12'], blocks, terminal);
    assert.deepEqual(
      docxQuoteRanges(map, range('0', 13)).body,
      terminal ? [] : [{ start: 13, end: 15 }],
    );
    assert.deepEqual(docxQuoteRanges(map, range('1', 0)).body, [
      { start: table.length + 2, end: table.length + 4 },
    ]);
  }
});

test('DOCX never treats a recycled copy offset as a document offset', () => {
  const paragraph = { type: 'paragraph', content: [] };
  const map = docxTextMap('', ['A😀', 'B😀', 'A😀'], [paragraph, paragraph, paragraph]);
  const selection = { text: 'A😀', start: 0, firstBlock: 2, lastBlock: 2 };
  assert.deepEqual(docxQuoteRanges(map, selection), { title: [], body: [] });
  const from = { key: '0', offset: 0 };
  const to = { key: '2', offset: 3 };
  for (const [anchor, focus] of [
    [from, to],
    [to, from],
  ]) {
    assert.equal(docxQuoteRanges(map, { ...selection, text: 'A😀\n\nA😀', anchor, focus }), null);
    assert.deepEqual(docxQuoteRanges(map, { ...selection, text: map.plain, anchor, focus }), {
      title: [],
      body: [{ start: 0, end: 13 }],
    });
  }
});

test('PDF page stays in a bounded label and identical passages on different pages remain distinct', () => {
  const text = '  甲方 [notice] 😀\n    <terms> & conditions  ';
  const source = '协议\n' + '合同'.repeat(50) + '.PDF';
  const first = buildPdfQuote(source, '第 12 页', text);
  const second = buildPdfQuote(source, '第 13 页', text);
  assert.equal(first.text, text);
  assert.match(first.label, /^协议 合同.*…\.PDF · 第 12 页$/);
  assert.ok(Buffer.byteLength(first.label) <= 64);
  assert.deepEqual(appendDistinctDraftQuotes([first], [first, second]), [first, second]);
  assert.deepEqual(buildPdfQuote('Agreement.pdf', 'Page 2', text), {
    label: 'Agreement.pdf · Page 2',
    text,
  });
});
