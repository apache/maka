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
  createBoundedLoadedMap,
  createMarkdownImageSegmentCache,
  extractMarkdownImagesFromDocument,
  isImageAttachment,
  markdownImageId,
} from '../app/bodyImageGalleryCore.ts';

test('extractMarkdownImagesFromDocument collects previewable images in reading order and skips custom, code, and linked images', () => {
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
          { type: 'image', src: '', alt: 'Empty placeholder' },
          { type: 'strong', content: [{ type: 'image', src: 'inline.png', alt: 'Inline' }] },
          {
            type: 'custom',
            name: 'badge',
            content: [{ type: 'image', src: 'custom-inline.png', alt: 'Custom inline' }],
          },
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
        name: 'room-invite',
        children: [
          { type: 'paragraph', content: [{ type: 'image', src: 'invite.png', alt: 'Invite' }] },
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

test('createBoundedLoadedMap enforces LRU capacity, dedupes identical values, and guards delete by owner token', () => {
  const map = createBoundedLoadedMap(2, (a, b) => a.uri === b.uri && a.w === b.w);
  const ownerA = {};
  const ownerB = {};

  assert.equal(map.set('img-1', { uri: 'a.png', w: 10 }, ownerA), true);
  assert.equal(map.set('img-1', { uri: 'a.png', w: 10 }, ownerA), false);
  assert.equal(map.set('img-1', { uri: 'a.png', w: 10 }, ownerB), false);
  assert.equal(map.delete('img-1', ownerA), false);
  assert.deepEqual(map.get('img-1'), { uri: 'a.png', w: 10 });

  assert.equal(map.set('img-2', { uri: 'b.png', w: 20 }, ownerA), true);
  assert.deepEqual(map.get('img-1'), { uri: 'a.png', w: 10 });
  assert.equal(map.set('img-3', { uri: 'c.png', w: 30 }, ownerA), true);
  assert.equal(map.size(), 2);
  assert.equal(map.get('img-2'), undefined);
  assert.deepEqual(map.get('img-1'), { uri: 'a.png', w: 10 });
  assert.deepEqual(map.get('img-3'), { uri: 'c.png', w: 30 });

  assert.equal(map.delete('img-1', ownerB), true);
  assert.equal(map.get('img-1'), undefined);
  assert.equal(map.delete('img-3'), true);
  assert.equal(map.size(), 0);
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
        id: markdownImageId('row:m1', 'markdown', 0, 'same.png'),
        title: 'First',
        sessionId: 'sess_1',
      },
      {
        kind: 'markdown',
        id: markdownImageId('row:m1', 'markdown', 1, 'same.png'),
        title: 'same.png',
        sessionId: 'sess_1',
      },
      {
        kind: 'markdown',
        id: markdownImageId('baka:t1:2', 'seg-0', 0, 'worker.png'),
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
        id: markdownImageId('room:r1', 'markdown', 0, 'room-md.png'),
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
