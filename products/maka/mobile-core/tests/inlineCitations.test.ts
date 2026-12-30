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
  citationsInDocument,
  inlineCitations,
  standaloneCitation,
} from '../app/screens/chats/inlineCitations.ts';

const part = { stepId: 'step-1', attemptId: 'attempt-1', ordinal: 0 };
const text = '先看😀文档。 [普通链接](https://example.org) 后一句。';
const source = 'https://developers.cloudflare.com/cloudflare-challenges/';
function row(key: string, values: Record<string, unknown>): HistoryRow {
  const first = {
    role: 'assistant',
    field: 'body',
    offset: 0,
    totalBytes: 0,
    runId: 'run-1',
    modelPart: part,
    ...values,
  };
  return { key, first, last: first, text: (values.text as string) ?? key } as unknown as HistoryRow;
}
const body = () => row('body', { text, totalBytes: Buffer.byteLength(text) });
const citation = (key: string, values: Record<string, unknown> = {}) =>
  row(key, {
    sourceCitation: true,
    modelPart: { ...part, ordinal: 1 },
    citation: {
      kind: 'url',
      url: source,
      title: 'Challenge solve issues · Cloudflare challenges docs',
    },
    citationAnchor: { kind: 'range', part: 0, start: 0, end: 7 },
    ...values,
  });

test('uses the cited part and Unicode scalar end, leaving ordinary Markdown in place', () => {
  const result = inlineCitations([body(), citation('source'), citation('duplicate')]);
  assert.deepEqual(result.markers.get('body'), [
    {
      afterByte: Buffer.byteLength('先看😀文档。'),
      url: source,
      title: 'Challenge solve issues · Cloudflare challenges docs',
      site: 'developers.cloudflare.com',
    },
  ]);
  const mounted = citationsInDocument(result.markers.get('body')!, result.sources.get('body')!, {
    blocks: [{ type: 'paragraph', content: [{ type: 'custom', name: 'source-0' }] }],
  });
  assert.deepEqual(mounted.markers, result.markers.get('body'));
  assert.deepEqual([...mounted.hidden], ['source', 'duplicate']);
  const unmounted = citationsInDocument(result.markers.get('body')!, result.sources.get('body')!, {
    blocks: [{ type: 'paragraph', content: [{ type: 'text', text: 'text' }] }],
  });
  assert.deepEqual(unmounted.markers, []);
  assert.equal(unmounted.hidden.size, 0);
  assert.equal(body().text, text);
});

test('never guesses a position across missing text, parts, attempts, or unanchored sources', () => {
  const rows = [
    body(),
    citation('missing-anchor', { citationAnchor: null }),
    citation('missing-part', { citationAnchor: { kind: 'range', part: 9, start: 0, end: 1 } }),
    citation('wrong-attempt', { modelPart: { ...part, attemptId: 'other', ordinal: 1 } }),
    citation('out-of-range', { citationAnchor: { kind: 'range', part: 0, start: 0, end: 999 } }),
    citation('bad-url', { citation: { kind: 'url', url: 'javascript:alert(1)' } }),
  ];
  assert.equal(inlineCitations(rows).sources.size, 0);
  const partial = body();
  partial.first.offset = 3;
  assert.equal(inlineCitations([partial, citation('source')]).sources.size, 0);
});

test('block-end waits for the entire part and ignores trailing whitespace', () => {
  const full = row('body', { text: '完成。  ', totalBytes: Buffer.byteLength('完成。  ') });
  const end = citation('source', { citationAnchor: { kind: 'block_end', part: 0 } });
  assert.equal(
    inlineCitations([full, end]).markers.get('body')?.[0].afterByte,
    Buffer.byteLength('完成。'),
  );
  full.last.totalBytes++;
  assert.equal(inlineCitations([full, end]).sources.size, 0);
});

test('a complete unanchored Cloudflare source remains separate and becomes a compact link', () => {
  const title = 'Challenge solve issues · Cloudflare challenges docs';
  const url =
    'https://developers.cloudflare.com/cloudflare-challenges/troubleshooting/challenge-solve-issues/';
  const text = `[${title}](${url})`;
  const actual = row('cloudflare', { sourceCitation: true, text, totalBytes: 151 });
  const document = {
    blocks: [
      {
        type: 'paragraph' as const,
        content: [
          { type: 'link' as const, url, content: [{ type: 'text' as const, text: title }] },
        ],
      },
    ],
  };
  assert.equal(Buffer.byteLength(text), 151);
  assert.deepEqual(standaloneCitation(actual, document), {
    url,
    title,
    site: 'developers.cloudflare.com',
  });
  assert.equal(inlineCitations([body(), actual]).sources.size, 0);
  actual.first.sourceCitation = false;
  assert.equal(standaloneCitation(actual, document), undefined);
  actual.first.sourceCitation = true;
  actual.last.totalBytes++;
  assert.equal(standaloneCitation(actual, document), undefined);
});
