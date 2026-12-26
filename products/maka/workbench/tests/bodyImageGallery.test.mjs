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
  createOccurrenceClaimer,
  extractMarkdownImagesFromDocument,
  isImageAttachment,
  markdownImageId,
  resolvePendingGalleryStep,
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

test('buildBodyImageDescriptors preserves visual order across user attachments, markdown, bot artifacts, and room messages', () => {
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
              position: { kind: 'live', path: [], sequence: 1 },
              attachmentIndex: 0,
            },
          },
        },
        {
          key: 1,
          name: 'photo.jpg',
          mimeType: 'image/jpeg',
          kind: 'image',
          read: {
            sessionId: 'sess_1',
            offset: 0,
            source: {
              kind: 'history',
              through: 1,
              position: { kind: 'live', path: [], sequence: 1 },
              attachmentIndex: 1,
            },
          },
        },
      ],
    },
    {
      ownerKey: 'bot:t2:7',
      sessionId: 'sess_1',
      imageSession: (target) => (target === 'worker.png' ? 'worker_9' : 'sess_1'),
      markdownSegments: [
        {
          segKey: 'md-0',
          images: [{ src: 'worker.png', alt: 'Worker Shot' }],
        },
      ],
      attachments: [
        {
          key: 'art_1',
          name: 'chart.png',
          mimeType: 'image/png',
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
      ownerKey: 'room:rm_3',
      sessionId: 'room_1',
      attachments: [
        {
          key: 0,
          name: 'room.webp',
          mimeType: 'image/webp',
          kind: 'image',
          read: {
            sessionId: 'room_1',
            offset: 0,
            source: { kind: 'room', messageId: 'rm_3', attachmentIndex: 0 },
          },
        },
      ],
    },
  ]);

  assert.deepEqual(
    descriptors.map((item) => ({
      kind: item.kind,
      id: item.id,
      title: item.title,
      sessionId: item.kind === 'markdown' ? item.sessionId : item.read.sessionId,
    })),
    [
      {
        kind: 'attachment',
        id: attachmentImageId('row:m1', 1),
        title: 'photo.jpg',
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
        id: markdownImageId('bot:t2:7', 'md-0', 'worker.png', 0),
        title: 'Worker Shot',
        sessionId: 'worker_9',
      },
      {
        kind: 'attachment',
        id: attachmentImageId('bot:t2:7', 'art_1'),
        title: 'chart.png',
        sessionId: 'sess_1',
      },
      {
        kind: 'attachment',
        id: attachmentImageId('room:rm_3', 0),
        title: 'room.webp',
        sessionId: 'room_1',
      },
    ],
  );
});

test('resolvePendingGalleryStep advances across prepended or appended boundary pages', () => {
  assert.equal(resolvePendingGalleryStep(['img_3', 'img_4'], 'img_3', -1), null);
  assert.equal(
    resolvePendingGalleryStep(['img_1', 'img_2', 'img_3', 'img_4'], 'img_3', -1),
    'img_2',
  );
  assert.equal(resolvePendingGalleryStep(['img_3', 'img_4'], 'img_4', 1), null);
  assert.equal(resolvePendingGalleryStep(['img_3', 'img_4', 'img_5'], 'img_4', 1), 'img_5');
  assert.equal(resolvePendingGalleryStep(['img_3', 'img_4'], 'missing', -1), null);
});
