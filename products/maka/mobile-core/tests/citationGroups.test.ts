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
import type { HistoryRow } from '../app/state/chat.ts';
import {
  citationRowKind,
  groupCitationItems,
  mountedCitations,
} from '../app/screens/chats/inlineCitations.ts';

const part = { stepId: 'step', attemptId: 'attempt', ordinal: 0 };
function row(key: string, text: string, values: Record<string, unknown> = {}): HistoryRow {
  const first = {
    runId: 'run',
    role: 'assistant',
    field: 'body',
    offset: 0,
    totalBytes: Buffer.byteLength(text),
    modelPart: part,
    ...values,
  };
  return { key, first, last: first, text } as unknown as HistoryRow;
}
function source(
  key: string,
  url = `https://${key}.example/`,
  values: Record<string, unknown> = {},
) {
  return row(key, key, {
    sourceCitation: true,
    modelPart: { ...part, ordinal: 1 },
    citation: { kind: 'url', url, title: key },
    ...values,
  });
}

const noDocument = () => {
  throw new Error('structured sources and ordinary body rows do not need a parse');
};

test('groups consecutive standalone sources but leaves Markdown and unsupported sources in order', () => {
  const body = row('body', 'Read [the link](https://example.org) and select this text.');
  const first = source('first');
  const hidden = source('inline');
  const second = source('second');
  const unsupported = source('unsupported', 'javascript:alert(1)');
  const last = source('last');
  const rows = [body, first, hidden, second, unsupported, last];
  const groups = groupCitationItems(rows, (item) =>
    citationRowKind(item, new Set(['inline']), noDocument),
  );
  assert.deepEqual(
    groups.map((group) => ({ source: group.source, texts: group.items.map((item) => item.text) })),
    [
      { source: false, texts: [body.text] },
      { source: true, texts: ['first', 'second'] },
      { source: false, texts: ['unsupported'] },
      { source: true, texts: ['last'] },
    ],
  );
});

test('an anchor absent from the parsed document stays in the standalone group', () => {
  const body = row('body', 'Visible paragraph.\n\n[doc]: https://example.org');
  const fallback = source('fallback', 'https://fallback.example/', {
    citationAnchor: { kind: 'block_end', part: 0 },
  });
  const next = source('next');
  const parsed = mountedCitations([body, fallback, next], () => ({
    blocks: [{ type: 'paragraph', content: [{ type: 'text', text: 'Visible paragraph.' }] }],
  }));
  const groups = groupCitationItems([body, fallback, next], (item) =>
    citationRowKind(item, parsed.hidden, noDocument),
  );
  assert.deepEqual(
    groups.map((group) => group.items.map((item) => item.key)),
    [['body'], ['fallback', 'next']],
  );
  assert.equal(parsed.markers.size, 0);

  const mounted = mountedCitations([body, fallback, next], (_text, extensions) => ({
    blocks: [{ type: 'paragraph', content: [{ type: 'custom', name: extensions[0].name }] }],
  }));
  const mountedGroups = groupCitationItems([body, fallback, next], (item) =>
    citationRowKind(item, mounted.hidden, noDocument),
  );
  assert.deepEqual(
    mountedGroups.map((group) => group.items.map((item) => item.key)),
    [['body'], ['next']],
  );
});

test('activity tools and unparseable source rows break groups without losing their contents', () => {
  const unparseable = row('raw', 'original source text', { sourceCitation: true });
  const entries = [
    { key: 'one', row: source('one') },
    { key: 'tool', row: undefined },
    { key: 'two', row: source('two') },
    { key: 'raw', row: unparseable },
    { key: 'three', row: source('three') },
  ];
  const groups = groupCitationItems(entries, (entry) =>
    entry.row ? citationRowKind(entry.row, new Set(), () => ({ blocks: [] })) : 'other',
  );
  assert.deepEqual(
    groups.map((group) => group.items.map((item) => item.key)),
    [['one'], ['tool'], ['two'], ['raw'], ['three']],
  );
  assert.equal(groups[3].items[0].row?.text, 'original source text');
});

test('only a complete legacy single-link source joins the website row', () => {
  const legacy = row('legacy', '[Docs](https://docs.example/)', { sourceCitation: true });
  const partial = row('partial', '[Docs](https://docs.example/)', { sourceCitation: true });
  partial.last.totalBytes++;
  const mixed = row('mixed', 'read [Docs](https://docs.example/)', { sourceCitation: true });
  const document = {
    blocks: [
      {
        type: 'paragraph' as const,
        content: [
          {
            type: 'link' as const,
            url: 'https://docs.example/',
            content: [{ type: 'text' as const, text: 'Docs' }],
          },
        ],
      },
    ],
  };
  const mixedDocument = {
    blocks: [
      {
        type: 'paragraph' as const,
        content: [{ type: 'text' as const, text: 'read ' }, ...document.blocks[0].content],
      },
    ],
  };
  const rows = [legacy, source('next'), partial, mixed];
  const groups = groupCitationItems(rows, (item) =>
    citationRowKind(item, new Set(), () => (item.key === 'mixed' ? mixedDocument : document)),
  );
  assert.deepEqual(
    groups.map((group) => group.items.map((item) => item.key)),
    [['legacy', 'next'], ['partial'], ['mixed']],
  );
});
