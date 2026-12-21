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
  createStringLineSource,
  DEFAULT_CSV_MAX_FIELD_CHARS,
  detectCsvDelimiter,
  isCsvFileName,
  parseCsvLines,
  parseCsvText,
} from '../app/viewers/csvParser.ts';

test('parses standard comma-separated CSV with LF, CRLF, and CR endings', () => {
  for (const eol of ['\n', '\r\n', '\r']) {
    const csv = ['name,city,score', 'Ada,Oslo,98', 'Grace,Lima,95'].join(eol) + eol;
    const result = parseCsvText(csv, { fileName: 'scores.csv' });
    assert.equal(result.delimiter, ',');
    assert.deepEqual(result.headers, ['name', 'city', 'score']);
    assert.deepEqual(result.rows, [
      ['Ada', 'Oslo', '98'],
      ['Grace', 'Lima', '95'],
    ]);
    assert.equal(result.columnCount, 3);
    assert.equal(result.rowCount, 2);
    assert.equal(result.truncated, null);
  }
});

test('supports RFC-4180 quoted fields, escaped quotes, and multiline values', () => {
  const csv = [
    'id,note,quote',
    '1,"hello, world","say ""hi"""',
    '2,"line one\r\nline two","""quoted"""',
    '3,"multi\nline\nvalue","plain"',
  ].join('\r\n');
  const result = parseCsvText(csv, { fileName: 'notes.csv' });
  assert.equal(result.delimiter, ',');
  assert.deepEqual(result.headers, ['id', 'note', 'quote']);
  assert.deepEqual(result.rows, [
    ['1', 'hello, world', 'say "hi"'],
    ['2', 'line one\nline two', '"quoted"'],
    ['3', 'multi\nline\nvalue', 'plain'],
  ]);
});

test('strips leading UTF-8 BOM from unquoted and quoted headers', () => {
  const unquoted = parseCsvText('\uFEFFname,value\nalpha,1\n', { fileName: 'bom.csv' });
  assert.deepEqual(unquoted.headers, ['name', 'value']);
  assert.deepEqual(unquoted.rows, [['alpha', '1']]);

  const quoted = parseCsvText('\uFEFF"name","value"\n"beta","2"\n', { fileName: 'bom-quoted.csv' });
  assert.deepEqual(quoted.headers, ['name', 'value']);
  assert.deepEqual(quoted.rows, [['beta', '2']]);
});

test('forces tab delimiter for .tsv and auto-detects comma, semicolon, and tab for .csv', () => {
  const tsvWithCommas = 'a\tb\n1,2,3\t4,5,6\n';
  const tsv = parseCsvText(tsvWithCommas, { fileName: 'data.TSV' });
  assert.equal(tsv.delimiter, '\t');
  assert.deepEqual(tsv.headers, ['a', 'b']);
  assert.deepEqual(tsv.rows, [['1,2,3', '4,5,6']]);

  const semicolonCsv = 'name;amount;note\nAlice;100;"a, b, c"\nBob;200;"x, y, z"\n';
  const semi = parseCsvText(semicolonCsv, { fileName: 'eu.csv' });
  assert.equal(semi.delimiter, ';');
  assert.deepEqual(semi.headers, ['name', 'amount', 'note']);
  assert.deepEqual(semi.rows, [
    ['Alice', '100', 'a, b, c'],
    ['Bob', '200', 'x, y, z'],
  ]);

  const tabCsv = 'k\tv\nfoo\tbar\nbaz\tqux\n';
  const tab = parseCsvText(tabCsv, { fileName: 'export.csv' });
  assert.equal(tab.delimiter, '\t');
  assert.deepEqual(tab.headers, ['k', 'v']);

  const singleCol = parseCsvText('item\napple\nbanana\n', { fileName: 'single.csv' });
  assert.equal(singleCol.delimiter, ',');
  assert.deepEqual(singleCol.headers, ['item']);
  assert.deepEqual(singleCol.rows, [['apple'], ['banana']]);

  assert.equal(detectCsvDelimiter(createStringLineSource('a;b\n1;2\n'), 'x.tsv'), '\t');
});

test('handles malformed quotes gracefully without throwing', () => {
  const unterminated = parseCsvText('a,b\n1,"unterminated\nsecond line', { fileName: 'bad.csv' });
  assert.deepEqual(unterminated.headers, ['a', 'b']);
  assert.deepEqual(unterminated.rows, [['1', 'unterminated\nsecond line']]);

  const midQuote = parseCsvText('a,b\nfoo"bar,baz\n', { fileName: 'mid.csv' });
  assert.deepEqual(midQuote.rows, [['foo"bar', 'baz']]);

  const trailingAfterQuote = parseCsvText('a,b\n"hello"world,2\n', { fileName: 'trail.csv' });
  assert.deepEqual(trailingAfterQuote.rows, [['helloworld', '2']]);
});

test('handles empty files, header-only files, and trailing delimiters', () => {
  for (const empty of ['', '\uFEFF', '\n', '\r\n']) {
    const res = parseCsvText(empty, { fileName: 'empty.csv' });
    assert.deepEqual(res.headers, []);
    assert.deepEqual(res.rows, []);
    assert.equal(res.columnCount, 0);
    assert.equal(res.rowCount, 0);
    assert.equal(res.truncated, null);
  }

  const headerOnly = parseCsvText('colA,colB\n', { fileName: 'header.csv' });
  assert.deepEqual(headerOnly.headers, ['colA', 'colB']);
  assert.deepEqual(headerOnly.rows, []);
  assert.equal(headerOnly.columnCount, 2);
  assert.equal(headerOnly.rowCount, 0);

  const trailingComma = parseCsvText('a,b,\n1,2,\n', { fileName: 'trailing.csv' });
  assert.deepEqual(trailingComma.headers, ['a', 'b', 'Column 3']);
  assert.deepEqual(trailingComma.rows, [['1', '2', '']]);
});

test('normalizes ragged rows and generates titles for empty or overflow columns', () => {
  const csv = 'id,,name\n1\n2,mid,Alice,extra1,extra2\n';
  const result = parseCsvText(csv, {
    fileName: 'ragged.csv',
    emptyColumnTitle: (i) => `Col #${i + 1}`,
  });
  assert.deepEqual(result.headers, ['id', 'Col #2', 'name', 'Col #4', 'Col #5']);
  assert.deepEqual(result.rows, [
    ['1', '', '', '', ''],
    ['2', 'mid', 'Alice', 'extra1', 'extra2'],
  ]);
  assert.equal(result.columnCount, 5);
});

test('streams line-by-line from CsvLineSource and stops reading at maxRows boundary', () => {
  const lines = ['k,v\n', 'a,1\n', 'b,2\n', 'c,3\n', 'd,4\n', 'e,5\n'];
  let maxIndexRead = -1;
  const source = {
    length: lines.length,
    at(index) {
      if (index > maxIndexRead) maxIndexRead = index;
      return { text: lines[index] };
    },
  };

  // Exact boundary (5 data rows with maxRows = 5): not truncated.
  const exact = parseCsvLines(source, { delimiter: ',', maxRows: 5 });
  assert.equal(exact.rowCount, 5);
  assert.equal(exact.truncated, null);

  // Truncated at maxRows = 2: stops on the first char of row 3 (line index 3) and never reads lines 4..5.
  maxIndexRead = -1;
  const truncated = parseCsvLines(source, { delimiter: ',', maxRows: 2 });
  assert.equal(truncated.rowCount, 2);
  assert.deepEqual(truncated.rows, [
    ['a', '1'],
    ['b', '2'],
  ]);
  assert.deepEqual(truncated.truncated, {
    reason: 'max_rows',
    parsedRows: 2,
    totalLines: 6,
  });
  assert.equal(maxIndexRead, 3);
});

test('enforces maxCols boundary and reports omittedCols', () => {
  const csv = 'c1,c2,c3,c4,c5\n1,2,3,4,5\n6,7,8,9,10\n';
  const exact = parseCsvText(csv, { maxCols: 5 });
  assert.equal(exact.columnCount, 5);
  assert.equal(exact.truncated, null);

  const capped = parseCsvText(csv, { maxCols: 3 });
  assert.equal(capped.columnCount, 3);
  assert.deepEqual(capped.headers, ['c1', 'c2', 'c3']);
  assert.deepEqual(capped.rows, [
    ['1', '2', '3'],
    ['6', '7', '8'],
  ]);
  assert.deepEqual(capped.truncated, {
    reason: 'max_cols',
    parsedRows: 2,
    totalLines: 3,
    omittedCols: 2,
  });
});

test('enforces maxBytes budget both across lines and inside a single oversized line', () => {
  const multiLine = 'h1,h2\n1111,2222\n3333,4444\n5555,6666\n';
  const cut = parseCsvText(multiLine, { delimiter: ',', maxBytes: 20 });
  assert.deepEqual(cut.headers, ['h1', 'h2']);
  assert.deepEqual(cut.rows, [['1111', '2222']]);
  assert.equal(cut.truncated?.reason, 'max_bytes');
  assert.equal(cut.truncated?.parsedRows, 1);

  // Single huge line truncated inside the header still terminates cleanly.
  const hugeLine = 'a,'.repeat(1000) + 'end';
  const singleCut = parseCsvText(hugeLine, { delimiter: ',', maxBytes: 20, maxCols: 50 });
  assert.equal(singleCut.truncated?.reason, 'max_bytes');
  assert.ok(singleCut.columnCount > 0 && singleCut.columnCount <= 20);
});

test('does not misclassify single-column CSV whose header contains semicolon or tab', () => {
  const semiHeader = 'Item; Note\nApple\nBanana\nCherry\nDate\n';
  const parsedSemi = parseCsvText(semiHeader, { fileName: 'items.csv' });
  assert.equal(parsedSemi.delimiter, ',');
  assert.deepEqual(parsedSemi.headers, ['Item; Note']);
  assert.deepEqual(parsedSemi.rows, [['Apple'], ['Banana'], ['Cherry'], ['Date']]);

  const twoLineSemi = 'Item; Note\nApple\n';
  const parsedTwoLine = parseCsvText(twoLineSemi, { fileName: 'two.csv' });
  assert.equal(parsedTwoLine.delimiter, ',');
  assert.deepEqual(parsedTwoLine.headers, ['Item; Note']);
  assert.deepEqual(parsedTwoLine.rows, [['Apple']]);

  const tabHeader = 'Item\tNote\nApple\nBanana\n';
  const parsedTab = parseCsvText(tabHeader, { fileName: 'tabs.csv' });
  assert.equal(parsedTab.delimiter, ',');
  assert.deepEqual(parsedTab.headers, ['Item\tNote']);
  assert.deepEqual(parsedTab.rows, [['Apple'], ['Banana']]);

  // Single-row header-only semicolon CSV still detects ';'.
  const headerOnlySemi = 'a;b;c\n';
  const parsedHeaderOnly = parseCsvText(headerOnlySemi, { fileName: 'header-only.csv' });
  assert.equal(parsedHeaderOnly.delimiter, ';');
  assert.deepEqual(parsedHeaderOnly.headers, ['a', 'b', 'c']);
});

test('detects delimiter when a quoted field extends past the 24-line sample', () => {
  for (const linesInNote of [23, 24, 30]) {
    const note = Array.from({ length: linesInNote }, () => 'line').join('\n');
    const parsed = parseCsvText(`id;note;score\n1;"${note}";98\n2;ok;95\n`, {
      fileName: 'scores.csv',
    });
    assert.equal(parsed.delimiter, ';', `delimiter for ${linesInNote}-line note`);
    assert.deepEqual(parsed.headers, ['id', 'note', 'score']);
    assert.equal(parsed.columnCount, 3);
    assert.equal(parsed.rowCount, 2);
    assert.equal(parsed.rows[0][2], '98');
    assert.equal(parsed.rows[1][0], '2');
  }

  const tabNote = Array.from({ length: 24 }, () => 'line').join('\n');
  const tabParsed = parseCsvText(`id\tnote\tscore\n1\t"${tabNote}"\t98\n2\tok\t95\n`, {
    fileName: 'scores.csv',
  });
  assert.equal(tabParsed.delimiter, '\t');
  assert.deepEqual(tabParsed.headers, ['id', 'note', 'score']);
  assert.equal(tabParsed.rows[0][2], '98');
});

test('detects delimiter when a quoted header extends past the sampling limits', () => {
  const headerNote = Array.from({ length: 25 }, (_, i) => `header line ${i}`).join('\n');
  const parsed = parseCsvText(`id;"${headerNote}";score\n1;note;98\n2;ok;95\n`, {
    fileName: 'scores.csv',
  });
  assert.equal(parsed.delimiter, ';');
  assert.deepEqual(parsed.headers, ['id', headerNote, 'score']);
  assert.deepEqual(parsed.rows, [
    ['1', 'note', '98'],
    ['2', 'ok', '95'],
  ]);
  assert.equal(parsed.columnCount, 3);

  const wideHeader = 'h'.repeat(33 * 1024);
  const capped = parseCsvText(`id;"${wideHeader}";score\n1;note;98\n2;ok;95\n`, {
    fileName: 'scores.csv',
  });
  assert.equal(capped.delimiter, ';');
  assert.equal(capped.headers[0], 'id');
  assert.equal(capped.headers[2], 'score');
  assert.deepEqual(capped.rows, [
    ['1', 'note', '98'],
    ['2', 'ok', '95'],
  ]);
});

test('does not confirm a header delimiter from a truncated quoted data row', () => {
  const value = Array.from({ length: 25 }, (_, i) => `line ${i}`).join('\n');
  const parsed = parseCsvText(`Owner;Notes\n"${value}"\n`, { fileName: 'notes.csv' });
  assert.equal(parsed.delimiter, ',');
  assert.deepEqual(parsed.headers, ['Owner;Notes']);
  assert.deepEqual(parsed.rows, [[value]]);
  assert.equal(parsed.columnCount, 1);

  const hugeValue = 'x'.repeat(33 * 1024);
  const capped = parseCsvText(`Owner;Notes\n"${hugeValue}"\n`, { fileName: 'notes.csv' });
  assert.equal(capped.delimiter, ',');
  assert.deepEqual(capped.headers, ['Owner;Notes']);
  assert.equal(capped.columnCount, 1);
  assert.equal(capped.rows[0][0].length, DEFAULT_CSV_MAX_FIELD_CHARS);
  assert.ok(capped.rows[0][0].endsWith('…'));

  const hugePastTail = 'x'.repeat(300 * 1024);
  const pastTail = parseCsvText(`Owner;Notes\n"${hugePastTail}"\n`, { fileName: 'notes.csv' });
  assert.equal(pastTail.delimiter, ',');
  assert.deepEqual(pastTail.headers, ['Owner;Notes']);
  assert.equal(pastTail.columnCount, 1);
});

test('keeps the header delimiter when the sampling budget cuts inside a quoted data field', () => {
  for (const chars of [10917, 10918]) {
    const csv = `note;id;score\n"${'界'.repeat(chars)}";1;98\nok;2;95\n`;
    const parsed = parseCsvText(csv, { fileName: 'scores.csv' });
    assert.equal(parsed.delimiter, ';', `delimiter for ${chars} characters`);
    assert.deepEqual(parsed.headers, ['note', 'id', 'score']);
    assert.equal(parsed.columnCount, 3);
    assert.equal(parsed.rows[0][2], '98');
    assert.equal(parsed.rows[1][1], '2');

    const streamed = parseCsvLines(createStringLineSource(csv), { fileName: 'scores.csv' });
    assert.equal(streamed.delimiter, ';', `streamed delimiter for ${chars} characters`);
    assert.equal(streamed.columnCount, 3);
  }

  const tabParsed = parseCsvText(`note\tid\tscore\n"${'界'.repeat(10918)}"\t1\t98\nok\t2\t95\n`, {
    fileName: 'scores.csv',
  });
  assert.equal(tabParsed.delimiter, '\t');
  assert.equal(tabParsed.columnCount, 3);
  assert.equal(tabParsed.rows[0][2], '98');
});

test('keeps the header delimiter when a quoted first data field passes the tail allowance', () => {
  const value = 'x'.repeat(300 * 1024);
  for (const delimiter of [';', '\t']) {
    const csv = `note${delimiter}id${delimiter}score\n"${value}"${delimiter}1${delimiter}98\nok${delimiter}2${delimiter}95\n`;
    const parsed = parseCsvText(csv, { fileName: 'scores.csv' });
    assert.equal(parsed.delimiter, delimiter);
    assert.deepEqual(parsed.headers, ['note', 'id', 'score']);
    assert.equal(parsed.columnCount, 3);
    assert.equal(parsed.rows[0][2], '98');
    assert.equal(parsed.rows[1][1], '2');
  }

  const multiline = Array.from({ length: 4000 }, () => 'y'.repeat(100)).join('\n');
  const parsedMultiline = parseCsvText(`note;id;score\n"${multiline}";1;98\nok;2;95\n`, {
    fileName: 'scores.csv',
  });
  assert.equal(parsedMultiline.delimiter, ';');
  assert.deepEqual(parsedMultiline.headers, ['note', 'id', 'score']);
  assert.equal(parsedMultiline.rows[0][2], '98');
});

test('stops sampling at the line window when no record is unfinished', () => {
  const prefix = `id;score\n1;98\n${'\n'.repeat(22)}`;
  for (const tail of ['2\n3\n4\n', '\n'.repeat(10000)]) {
    const csv = prefix + tail;
    const source = createStringLineSource(csv);
    let reads = 0;
    const delimiter = detectCsvDelimiter({
      length: source.length,
      at(index) {
        reads += 1;
        return source.at(index);
      },
    });
    assert.equal(delimiter, ';', `delimiter for tail length ${tail.length}`);
    assert.equal(reads, 24, `line reads for tail length ${tail.length}`);
    assert.equal(parseCsvText(csv).rows[0][1], '98');
  }

  const note = Array.from({ length: 24 }, () => 'line').join('\n');
  const crossing = `id;score\n1;"${note}"\n2;ok\n${'junk\n'.repeat(8)}`;
  const parsed = parseCsvText(crossing, { fileName: 'scores.csv' });
  assert.equal(parsed.delimiter, ';');
  assert.equal(parsed.columnCount, 2);
  assert.equal(parsed.rows[0][1], note);
});

test('ends the byte window between records at exactly 32 KiB for ASCII and multibyte text', () => {
  const note = 'x'.repeat(16375);
  const prefix = `note;score\n${note};98\n${note}\n3\n`;
  for (const block of [prefix, prefix.replace('xxx', '界')]) {
    assert.equal(new TextEncoder().encode(block).length, 32768);
    const parsed = parseCsvText(`${block}4\n`, { fileName: 'scores.csv' });
    assert.equal(parsed.delimiter, ';');
    assert.equal(parsed.columnCount, 2);
    assert.equal(parsed.rows[0][1], '98');
    assert.equal(parsed.truncated, null);
  }
});

test('reuses sampled lines without double-materializing line 0 and caps oversized fields safely', () => {
  // Exact maxFieldChars boundary is not truncated; +1 is truncated with ellipsis and reports max_field_chars.
  const exact = parseCsvText('k,v\n1,0123456789\n', { maxFieldChars: 10 });
  assert.equal(exact.rows[0][1], '0123456789');
  assert.equal(exact.truncated, null);

  const over = parseCsvText('k,v\n1,0123456789abcdef\n', { maxFieldChars: 10 });
  assert.equal(over.rows[0][1], '012345678…');
  assert.equal(over.rows[0][1].length, 10);
  assert.deepEqual(over.truncated, {
    reason: 'max_field_chars',
    parsedRows: 1,
    totalLines: 2,
    truncatedCells: 1,
  });

  // 20 MB single-line file without newlines or commas: reads line 0 only once, caps cell length,
  // stops at byte budget, and finishes quickly without hanging.
  const hugeLine = 'x'.repeat(20 * 1024 * 1024);
  let lineZeroReads = 0;
  const hugeSource = {
    length: 1,
    at(index) {
      if (index === 0) lineZeroReads += 1;
      return { text: hugeLine };
    },
  };
  const startedAt = Date.now();
  const hugeParsed = parseCsvLines(hugeSource, { fileName: 'huge.csv' });
  const elapsedMs = Date.now() - startedAt;

  assert.equal(lineZeroReads, 1);
  assert.equal(hugeParsed.columnCount, 1);
  assert.equal(hugeParsed.rowCount, 0);
  assert.equal(hugeParsed.headers[0].length, DEFAULT_CSV_MAX_FIELD_CHARS);
  assert.ok(hugeParsed.headers[0].endsWith('…'));
  assert.equal(hugeParsed.truncated?.reason, 'max_bytes');
  assert.equal(hugeParsed.truncated?.truncatedCells, 1);
  assert.ok(elapsedMs < 5000, `expected fast bounded parse, took ${elapsedMs}ms`);
});

test('drops partial tail record when delimiter sampling hits 32 KiB byte cap', () => {
  const cols = Array.from({ length: 20 }, (_, i) => `col${i + 1}`);
  const header = cols.join(';');
  const wideField = 'a'.repeat(33 * 1024);
  const row1 = cols.map((_, i) => (i === 3 ? wideField : `v${i + 1}`)).join(';');
  const row2 = cols.map((_, i) => `r2_${i + 1}`).join(';');
  const csv = `${header}\n${row1}\n${row2}\n`;

  const parsed = parseCsvText(csv, { fileName: 'wide-semi.csv' });
  assert.equal(parsed.delimiter, ';');
  assert.equal(parsed.columnCount, 20);
  assert.equal(parsed.rowCount, 2);
  assert.equal(parsed.headers[0], 'col1');
  assert.equal(parsed.headers[19], 'col20');
});

test('matches .csv and .tsv file names case-insensitively', () => {
  assert.equal(isCsvFileName('metrics.csv'), true);
  assert.equal(isCsvFileName('path/to/DATA.TSV'), true);
  assert.equal(isCsvFileName('notes.md'), false);
  assert.equal(isCsvFileName('main.rs'), false);
  assert.equal(isCsvFileName('README'), false);
});
