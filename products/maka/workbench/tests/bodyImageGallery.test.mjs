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
  attachmentImageId,
  buildBodyImageDescriptors,
  createMarkdownImageSegmentCache,
  createOccurrenceClaimer,
  extractMarkdownImagesFromDocument,
  isImageAttachment,
  markdownImageId,
} from '../app/bodyImageGalleryCore.ts';

test('extractMarkdownImagesFromDocument collects previewable images in reading order and skips mermaid, spec, code, and linked images', () => {
  const doc = {
    blocks: [
      {
        type: 'heading',
        content: [{ type: 'image', src: 'heading.png', alt: 'Header' }],
      },
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Intro ' },
          { type: 'strong', content: [{ type: 'image', src: 'inline.png', alt: 'Inline' }] },
          {
            type: 'link',
            url: 'https://example.com',
            content: [{ type: 'image', src: 'linked.png', alt: 'Badge' }],
          },
        ],
      },
      { type: 'codeBlock', code: '![not-an-image](code.png)' },
      {
        type: 'custom',
        name: 'mermaid',
        children: [
          { type: 'paragraph', content: [{ type: 'image', src: 'diagram.png', alt: 'Mermaid' }] },
        ],
      },
      {
        type: 'custom',
        name: 'spec',
        children: [
          { type: 'paragraph', content: [{ type: 'image', src: 'spec.png', alt: 'Spec' }] },
        ],
      },
      {
        type: 'blockquote',
        children: [
          {
            type: 'list',
            items: [
              {
                children: [
                  {
                    type: 'paragraph',
                    content: [{ type: 'image', src: 'list.png', alt: 'List' }],
                  },
                ],
              },
            ],
          },
        ],
      },
      {
        type: 'table',
        head: [{ content: [{ type: 'image', src: 'head.png', alt: 'Head' }] }],
        rows: [[{ content: [{ type: 'image', src: 'cell.png', alt: 'Cell' }] }]],
      },
      {
        type: 'details',
        summary: [{ type: 'image', src: 'summary.png', alt: 'Summary' }],
        children: [
          { type: 'paragraph', content: [{ type: 'image', src: 'detail.png', alt: 'Detail' }] },
        ],
      },
    ],
    footnotes: [
      {
        children: [
          { type: 'paragraph', content: [{ type: 'image', src: 'foot.png', alt: 'Foot' }] },
        ],
      },
    ],
  };

  assert.deepEqual(
    extractMarkdownImagesFromDocument(doc).map((item) => item.src),
    [
      'heading.png',
      'inline.png',
      'list.png',
      'head.png',
      'cell.png',
      'summary.png',
      'detail.png',
      'foot.png',
    ],
  );
});

test('createOccurrenceClaimer aligns repeated image sources and reuses released slots', () => {
  const claimer = createOccurrenceClaimer();
  assert.equal(claimer.claim('dup.png'), 0);
  assert.equal(claimer.claim('other.png'), 0);
  assert.equal(claimer.claim('dup.png'), 1);

  claimer.release('dup.png', 0);
  assert.equal(claimer.claim('dup.png'), 0);
  assert.equal(claimer.claim('dup.png'), 2);
});

test('buildBodyImageDescriptors preserves visual order across user attachments, markdown, baka artifacts, and room messages', () => {
  assert.equal(isImageAttachment('image/png'), true);
  assert.equal(isImageAttachment('image/*', 'image'), true);
  assert.equal(isImageAttachment('application/pdf', 'file'), false);

  const descriptors = buildBodyImageDescriptors([
    {
      ownerKey: 'row:m1',
      sessionId: 'sess_1',
      attachmentsFirst: true,
      markdownSegments: [
        {
          segKey: 'markdown',
          images: [
            { src: 'same.png', alt: 'First' },
            { src: 'same.png', alt: '' },
          ],
        },
      ],
      attachments: [
        {
          key: 0,
          name: 'doc.pdf',
          mimeType: 'application/pdf',
          kind: 'file',
          read: {
            sessionId: 'sess_1',
            offset: 0,
            source: {
              kind: 'history',
              through: 1,
              position: { kind: 'live', sequence: 1, fact: 0, itemIndex: 0 },
              attachmentIndex: 0,
            },
          },
        },
        {
          key: 1,
          name: 'user-shot.png',
          mimeType: 'image/png',
          kind: 'image',
          read: {
            sessionId: 'sess_1',
            offset: 0,
            source: {
              kind: 'history',
              through: 1,
              position: { kind: 'live', sequence: 1, fact: 0, itemIndex: 0 },
              attachmentIndex: 1,
            },
          },
        },
      ],
    },
    {
      ownerKey: 'baka:t1:2',
      sessionId: 'sess_1',
      imageSession: (src) => (src === 'worker.png' ? 'worker_1' : 'sess_1'),
      markdownSegments: [
        {
          segKey: 'seg-0',
          images: [{ src: 'worker.png', alt: 'Worker shot' }],
        },
      ],
      attachments: [
        {
          key: 'art_1',
          name: 'artifact.webp',
          mimeType: 'image/webp',
          kind: 'image',
          read: {
            sessionId: 'sess_1',
            offset: 0,
            source: { kind: 'artifact', id: 'art_1' },
          },
        },
      ],
    },
    {
      ownerKey: 'room:r1',
      sessionId: 'room_1',
      markdownSegments: [
        {
          segKey: 'markdown',
          images: [{ src: 'room-md.png', alt: 'Room md' }],
        },
      ],
      attachments: [
        {
          key: 0,
          name: 'room-att.jpg',
          mimeType: 'image/jpeg',
          kind: 'image',
          read: {
            sessionId: 'room_1',
            offset: 0,
            source: { kind: 'room', messageId: 'r1', attachmentIndex: 0 },
          },
        },
      ],
    },
  ]);

  assert.deepEqual(
    descriptors.map((entry) => ({
      kind: entry.kind,
      id: entry.id,
      title: entry.title,
      sessionId: entry.kind === 'markdown' ? entry.sessionId : entry.read.sessionId,
    })),
    [
      {
        kind: 'attachment',
        id: attachmentImageId('row:m1', 1),
        title: 'user-shot.png',
        sessionId: 'sess_1',
      },
      {
        kind: 'markdown',
        id: markdownImageId('row:m1', 'markdown', 'same.png', 0),
        title: 'First',
        sessionId: 'sess_1',
      },
      {
        kind: 'markdown',
        id: markdownImageId('row:m1', 'markdown', 'same.png', 1),
        title: 'same.png',
        sessionId: 'sess_1',
      },
      {
        kind: 'markdown',
        id: markdownImageId('baka:t1:2', 'seg-0', 'worker.png', 0),
        title: 'Worker shot',
        sessionId: 'worker_1',
      },
      {
        kind: 'attachment',
        id: attachmentImageId('baka:t1:2', 'art_1'),
        title: 'artifact.webp',
        sessionId: 'sess_1',
      },
      {
        kind: 'markdown',
        id: markdownImageId('room:r1', 'markdown', 'room-md.png', 0),
        title: 'Room md',
        sessionId: 'room_1',
      },
      {
        kind: 'attachment',
        id: attachmentImageId('room:r1', 0),
        title: 'room-att.jpg',
        sessionId: 'room_1',
      },
    ],
  );
});

test('createMarkdownImageSegmentCache caches finalized entries with LRU eviction and bypasses streaming prefixes', () => {
  const cache = createMarkdownImageSegmentCache(2);
  let calls = 0;

  const first = cache.getOrCompute('final-1', { streaming: false }, () => ++calls);
  const second = cache.getOrCompute('final-2', { streaming: false }, () => ++calls);
  assert.equal(first, 1);
  assert.equal(second, 2);
  assert.equal(cache.size(), 2);

  // Streaming chunks must not be stored in the cache or evict finalized entries.
  for (let i = 0; i < 10; i++) {
    const streamed = cache.getOrCompute(`stream-prefix-${i}`, { streaming: true }, () => ++calls);
    assert.equal(streamed, 3 + i);
  }
  assert.equal(cache.size(), 2);
  assert.equal(cache.has('final-1'), true);
  assert.equal(cache.has('final-2'), true);

  // Refresh final-1 as most recently used, then insert final-3 to evict final-2.
  assert.equal(
    cache.getOrCompute('final-1', { streaming: false }, () => ++calls),
    1,
  );
  assert.equal(calls, 12);
  const third = cache.getOrCompute('final-3', { streaming: false }, () => ++calls);
  assert.equal(third, 13);
  assert.equal(cache.size(), 2);
  assert.equal(cache.has('final-1'), true);
  assert.equal(cache.has('final-2'), false);
  assert.equal(cache.has('final-3'), true);
});
