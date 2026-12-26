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
  annotationLayout,
  annotationRanges,
  annotationSpans,
  annotationRow,
  markdownAnnotationRanges,
  restoreAnnotation,
} from '../app/messageAnnotationCore.ts';
import { splitSpecMarkdown } from '../app/spec/session.ts';

test('annotation cards stay in reading order and the editor follows its line without overlapping neighbours', () => {
  const cards = [
    { id: 'third', top: 290, height: 78 },
    { id: 'first', top: 60, height: 92 },
    { id: 'second', top: 110, height: 148 },
  ];
  for (const height of [120, 360, 710]) {
    for (const scroll of [-140, 0, 90, 420]) {
      const anchors = cards.map((card) => ({ ...card, top: card.top - scroll }));
      for (const editing of [undefined, ...cards.map((card) => card.id)]) {
        const layout = annotationLayout(anchors, height, editing);
        assert.deepEqual(
          layout.items.map(({ card }) => card.id),
          ['first', 'second', 'third'],
        );
        let bottom = -layout.scrollTop;
        for (const { card, margin } of layout.items) {
          assert.ok(margin >= 0);
          const top = bottom + margin;
          if (card.id === editing) {
            assert.equal(top, Math.max(0, Math.min(card.top, height - card.height)));
          }
          bottom = top + card.height;
        }
        assert.ok(layout.minHeight >= height + layout.scrollTop);
      }
    }
  }
});

test('independent notes keep their original vertical spacing when the editor fits', () => {
  const cards = [
    { id: 'first', top: 65, height: 90 },
    { id: 'second', top: 320, height: 150 },
  ];
  for (const editing of [undefined, 'first', 'second']) {
    const { items, scrollTop } = annotationLayout(cards, 600, editing);
    assert.equal(scrollTop, 0);
    assert.deepEqual(
      items.map(({ margin }) => margin),
      [65, 165],
    );
  }
});

test('a long history of earlier notes does not push a visible passage out of the rail', () => {
  const previous = Array.from({ length: 200 }, (_, index) => ({
    id: String(index),
    top: (index - 200) * 40,
    height: 100,
  }));
  const current = { id: 'current', top: 40, height: 110 };
  const { items, scrollTop } = annotationLayout([...previous, current], 420);
  const bottom = items.reduce((end, { margin, card }) => end + margin + card.height, -scrollTop);
  assert.equal(bottom - current.height, current.top);
  assert.ok(scrollTop > 0);
});

const note = (text, start, source = 'plain') => ({
  location: { source, start },
  quote: { text, note: 'Check this' },
});

test('repeated passages require a verified UTF-16 position in the same view', () => {
  const text = '🌱计划 / 计划 / 计划';
  for (const start of [2, 7, 12]) {
    const notes = [note('计划', start)];
    const [range] = annotationRanges(text, notes, 'plain');
    assert.equal(range.start, start);
    assert.equal(range.end, start + 2);
    assert.equal(range.unique, false);
    assert.deepEqual(annotationRanges(text, notes, 'markdown'), []);
  }
  assert.deepEqual(annotationRanges(text, [note('计划', undefined), note('计划', 1)], 'plain'), []);
  const [trimmed] = annotationRanges(text, [note(' 计划 ', 6)], 'plain');
  assert.equal(trimmed.start, 7);
});

test('switching to Markdown source highlights only an unambiguous literal excerpt', () => {
  const notes = [note('cancel', 3, 'markdown')];
  assert.equal(annotationRanges('🌱 **cancel**', notes, 'source')[0].start, 5);
  assert.deepEqual(annotationRanges('**cancel** cancel', notes, 'source'), []);
  assert.deepEqual(annotationRanges('other', notes, 'source'), []);
});

test('a saved passage belongs to just one side of a Spec block', () => {
  const segments = splitSpecMarkdown(
    '🌱 Echo before\n\n~~~spec\n{"root":"status","elements":{"status":{"type":"Text","props":{"text":"Ready"}}}}\n~~~\n\nEcho after',
  );
  const parts = segments
    .filter((s) => s.kind === 'markdown')
    .map((s) => ({ ...s, text: s.text.trim() }));
  const restored = (source, start) =>
    restoreAnnotation({
      id: `saved-${start}`,
      revision: 1,
      annotation: {
        target: {
          kind: 'history',
          position: { kind: 'live', sequence: 1, itemIndex: 0, fact: 'reply' },
        },
        source,
        start,
        quote: { text: 'Echo' },
      },
    });
  const matches = (annotations, complete = true) => {
    const ranges = markdownAnnotationRanges(parts, annotations, complete);
    return parts.map(({ key }) => (ranges.get(key) ?? []).map(({ start, end }) => [start, end]));
  };
  const first = restored('markdown', 3);
  const second = restored(parts[1].key, 22);
  assert.deepEqual(matches([first]), [[[3, 7]], []]);
  assert.deepEqual(matches([second]), [[], [[0, 4]]]);
  assert.deepEqual(matches([first, second]), [[[3, 7]], [[0, 4]]]);
  assert.deepEqual(matches([restored('markdown', null), restored('markdown', 2)]), [[], []]);
  assert.deepEqual(matches([restored('source', 3)]), [[], []]);
  assert.deepEqual(matches([note(' Echo', 2, 'markdown')]), [[[3, 7]], []]);
  assert.deepEqual(matches([second], false), [[], []]);
  assert.equal(
    markdownAnnotationRanges(parts.slice(0, 1), [second], false).get(parts[0].key).length,
    0,
  );
  assert.deepEqual(matches([note('after', undefined, 'source')]), [[], [[5, 10]]]);
});

test('Bot replies keep local offsets while a whole-view selection cannot use a later local offset', () => {
  const parts = [
    { key: 'm:0', start: 0, text: 'Echo' },
    { key: 'm:1', start: 55, text: 'Echo Echo' },
  ];
  const bot = note('Echo', 5, 'm:1');
  const matches = markdownAnnotationRanges(parts, [bot], true, true);
  assert.deepEqual(matches.get('m:0'), []);
  assert.deepEqual(
    matches.get('m:1').map(({ start, end }) => [start, end]),
    [[5, 9]],
  );
  const ambiguous = note('Echo', 5, 'markdown');
  ambiguous.location.segment = 'm:1';
  assert.deepEqual(markdownAnnotationRanges(parts, [ambiguous], true).get('m:1'), []);
});

test('restored notes keep a typed source address and never move to a duplicate in a partial body', () => {
  const target = {
    kind: 'history',
    position: { kind: 'live', sequence: 7, itemIndex: 1, fact: 'reply' },
  };
  const saved = JSON.parse(
    JSON.stringify({
      id: 'second',
      revision: 3,
      annotation: {
        target,
        source: 'markdown',
        start: 8,
        quote: { text: '取消', note: '保留原文件' },
      },
    }),
  );
  const restored = restoreAnnotation(saved);
  assert.equal(restored.revision, 3);
  assert.equal(restored.row, annotationRow(target));
  assert.notEqual(restored.row, annotationRow({ kind: 'bot', sequence: 7 }));
  assert.notEqual(
    restored.row,
    annotationRow({ kind: 'history', position: { ...target.position, itemIndex: 0 } }),
  );
  assert.deepEqual(annotationRanges('🌱 取消 / ', [restored], 'markdown', false), []);
  const [match] = annotationRanges('🌱 取消 / 取消', [restored], 'markdown');
  assert.deepEqual([match.start, match.end, match.annotation.quote.note], [8, 10, '保留原文件']);
});

test('a highlight restores without a comment and keeps its identity when annotated', () => {
  const entry = {
    id: 'selection',
    revision: 1,
    annotation: {
      target: { kind: 'bot', sequence: 17 },
      source: 'markdown',
      start: 3,
      quote: { text: '保存' },
    },
  };
  const highlight = restoreAnnotation(entry);
  assert.deepEqual(highlight.quote, { text: '保存' });
  const edited = restoreAnnotation({
    ...entry,
    revision: 2,
    annotation: { ...entry.annotation, quote: { ...entry.annotation.quote, note: '再次确认' } },
  });
  for (const card of [highlight, edited]) {
    const [match] = annotationRanges('保存，保存', [card], 'markdown');
    assert.deepEqual(
      [card.row, match.start, match.end, match.annotation.id],
      [highlight.row, 3, 5, entry.id],
    );
  }
});

test('annotation spans preserve text and UTF-8 offsets through overlapping selections, fragments and gaps', () => {
  const row = {
    text: '🌿前半段后半段!',
    fragments: [
      { offset: 13, text: '🌿前半' },
      { offset: 23, text: '段后半段' },
      { offset: 42, text: '!' },
    ],
  };
  const a = note('前半段', 2);
  const b = note('段后半', 4);
  const c = note('!', 8);
  for (const notes of [[a, b, c], [c, b, a], [a], [b], []]) {
    const spans = annotationSpans(row, notes, 'plain');
    assert.equal(spans.map((span) => span.text).join(''), row.text);
    let cursor = 0;
    for (const span of spans) {
      const expected =
        13 + Buffer.byteLength(row.text.slice(0, cursor)) + (span.text === '!' ? 7 : 0);
      assert.equal(span.offset, expected);
      for (let i = 0; i < span.text.length; i++) {
        const selected = notes.some(
          ({ location, quote }) =>
            cursor + i >= location.start && cursor + i < location.start + quote.text.length,
        );
        assert.equal(!!span.annotation, selected);
      }
      cursor += span.text.length;
    }
  }
});
