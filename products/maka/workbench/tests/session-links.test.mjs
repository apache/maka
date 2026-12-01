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
  accessibleLinkNames,
  documentTargets,
  recentLinks,
  verifiedAttachmentImage,
} from '../app/sessionLinks.ts';

test('collects links and image targets in document order, excluding code', () => {
  const link = (url) => ({ type: 'link', url, content: [{ type: 'text', text: 'Read more' }] });
  const document = {
    blocks: [
      { type: 'list', items: [{ children: [{ type: 'paragraph', content: [link('notes.md')] }] }] },
      { type: 'codeBlock', code: 'https://ignored.example', content: [link('ignored')] },
      { type: 'table', head: [], rows: [[{ content: [{ type: 'image', src: 'attachment:x' }] }]] },
    ],
    footnotes: [{ children: [{ type: 'paragraph', content: [link('https://example.org')] }] }],
  };
  assert.deepEqual(documentTargets(document), [
    { target: 'notes.md', label: 'Read more', kind: 'File' },
    { target: 'attachment:x', label: 'attachment:x', kind: 'Image' },
    { target: 'https://example.org', label: 'Read more', kind: 'Web page' },
  ]);
});

test('retains the newest mention of each target and distinguishes scoped file targets', () => {
  const web = { target: 'https://example.org', key: 'https://example.org', sessionId: 'a', at: 1 };
  const file = { target: 'notes.md', key: '["a","notes.md"]', sessionId: 'a', at: 2 };
  const other = { ...file, key: '["b","notes.md"]', sessionId: 'b' };
  const latest = { ...web, at: 3, sessionId: 'b' };
  assert.deepEqual(recentLinks([latest, file, web, other]), [latest, other, file]);
});

test('derives concise names and types while retaining the verbatim destination', () => {
  for (const [target, title, label, kind] of [
    [
      'https://user:pass@docs.example.org/guide?q=abc#section',
      undefined,
      'docs.example.org',
      'Web page',
    ],
    ['https://example.org/picture.PNG?size=3#preview', undefined, 'picture.PNG', 'Image'],
    ['https://example.org/download.pdf?q=doc', 'Design brief', 'Design brief', 'File'],
    ['review/Design notes.md#L12-L15', undefined, 'Design notes.md', 'File'],
  ]) {
    const link = { type: 'link', url: target, title, content: [{ type: 'text', text: target }] };
    assert.deepEqual(documentTargets({ blocks: [{ type: 'paragraph', content: [link] }] }), [
      { target, label, kind },
    ]);
  }
});

function bareLink(target) {
  return documentTargets({
    blocks: [
      {
        type: 'paragraph',
        content: [{ type: 'link', url: target, content: [{ type: 'text', text: target }] }],
      },
    ],
  })[0];
}

test('gives same-host destinations separate spoken names without reading query secrets', () => {
  const targets = [
    'https://example.org/guide?token=secret',
    'https://example.org/guide#section',
    'https://example.org/help',
  ];
  const names = accessibleLinkNames(
    targets.map((target) => ({ ...bareLink(target), key: target })),
  );
  assert.deepEqual(
    [...names.values()],
    ['example.org · guide · 1', 'example.org · guide · 2', 'example.org · help'],
  );
});

test('ordinary attachment links use source-scoped image metadata', async () => {
  for (const target of ['attachment:abc', 'maka://runtime/attachments/abc']) {
    const link = bareLink(target);
    const probe = (read) => verifiedAttachmentImage(link.target, 'sender', read);
    assert.equal(
      await probe(async (request) => {
        assert.deepEqual(request, {
          sessionId: 'sender',
          source: { kind: 'artifact', id: 'abc' },
          offset: 0,
        });
        return { mimeType: 'image/png' };
      }),
      true,
    );
    assert.equal(
      await probe(async () => {
        throw new Error('agent_image_source_invalid');
      }),
      false,
    );
    assert.equal(await probe(async () => ({ mimeType: 'application/pdf' })), false);
  }
});

test('classifies the filename before query, fragment or line anchor and retains the full target', () => {
  for (const target of [
    'screens/first capture.PNG?size=2',
    'screens/first capture.PNG#thumbnail',
    'screens/first capture.PNG#l12-l18',
  ]) {
    assert.deepEqual(bareLink(target), { target, label: 'first capture.PNG', kind: 'Image' });
  }
  assert.equal(bareLink('notes.txt?image=preview.png').kind, 'File');
});
