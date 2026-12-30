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
import type { HistoryRow } from '../app/state/chat';
import { attachmentReports, replyAttachment } from '../app/state/replyAttachment.ts';
import { replyGallery, replyImageName } from '../app/state/replyImages.ts';
import {
  collectReplyImages,
  normalizeReplyImageAlts,
  fitReplyImage,
  replyMarkdownInput,
} from '../app/screens/chats/replyGallery.ts';

const text = (text: string) => ({ type: 'text' as const, text });
const link = (url: string, label = url) => ({
  type: 'link' as const,
  url,
  content: [text(label)],
});

test('picture paragraphs become strips without swallowing prose, file links or code', () => {
  const files = {
    type: 'paragraph' as const,
    content: [text('Build: '), link('app.ipa', 'Install')],
  };
  const sample = { type: 'codeBlock' as const, code: '[example](not-a-picture.png)' };
  const { document, groups, sources } = collectReplyImages(
    {
      blocks: [
        files,
        sample,
        {
          type: 'paragraph',
          content: [link('one.png', 'One'), text(' · '), link('two.png', 'Two')],
        },
        { type: 'paragraph', content: [{ type: 'image', src: 'three.png', alt: 'Three' }] },
      ],
    },
    (path) => (path.endsWith('.png') ? { kind: 'workspace', path } : undefined),
  );
  assert.deepEqual(document.blocks.slice(0, 2), [files, sample]);
  assert.deepEqual(
    groups.map((group) => group.map((tile) => tile.label)),
    [['One', 'Two']],
  );
  assert.deepEqual(
    sources.map((source) => source.kind === 'workspace' && source.path),
    ['one.png', 'two.png', 'three.png'],
  );
});

test('workspace aliases share the first tile and pager position without swallowing other links', () => {
  const a = { kind: 'workspace' as const, path: 'a.png' };
  const b = { kind: 'workspace' as const, path: 'b.png' };
  const { document, groups, sources } = collectReplyImages(
    {
      blocks: [
        { type: 'paragraph', content: [link('a.png', 'First'), link('b.png'), link('./a.png')] },
        { type: 'paragraph', content: [link('readme.md'), link('b.png')] },
      ],
    },
    (url) =>
      url.endsWith('.png') ? { kind: 'workspace', path: url.replace(/^\.\//, '') } : undefined,
  );
  assert.deepEqual(
    document.blocks.map((block) => block.type),
    ['custom', 'paragraph', 'custom'],
  );
  assert.deepEqual(
    groups[0].map((tile) => tile.label),
    ['First', 'b.png'],
  );
  assert.deepEqual(sources, [a, b]);
  assert.equal(replyGallery(sources, { ...a }).gallery?.index, 0);
  assert.equal(replyGallery(sources, groups[0][1].source).gallery?.index, 1);
});

test('artifact aliases merge only within their owning session and select the exact page', () => {
  const resolve = (url: string) => replyAttachment(url, 'home', undefined, () => new Map());
  const other = 'maka://session/other/attachments/photo';
  const { groups, sources } = collectReplyImages(
    {
      blocks: [
        {
          type: 'paragraph',
          content: [
            link('attachment:photo'),
            link(other),
            link('maka://session/home/attachments/photo'),
            link('maka://runtime/attachments/photo'),
          ],
        },
      ],
    },
    resolve,
  );
  assert.deepEqual(
    groups[0].map((tile) => tile.source),
    [
      { kind: 'artifact', id: 'photo' },
      { kind: 'artifact', id: 'photo', sessionId: 'other' },
    ],
  );
  const preview = replyGallery(sources, resolve(other)!);
  assert.equal(preview.gallery?.items.length, 2);
  assert.equal(preview.gallery?.index, 1);
  assert.deepEqual(preview.gallery.items[1].location.source, preview.location.source);
  assert.equal(replyGallery(sources, resolve('attachment:photo')!).gallery?.index, 0);
  assert.equal(
    replyGallery(sources, resolve('maka://session/third/attachments/photo')!).gallery,
    undefined,
  );
});

test('replyMarkdownInput reuses the parsed document even when no gallery groups are produced', () => {
  const body = 'See photo ![preview](photo.png) inline.';
  const parsed = {
    blocks: [
      {
        type: 'paragraph' as const,
        content: [
          text('See photo '),
          { type: 'image' as const, src: 'photo.png', alt: 'preview' },
          text(' inline.'),
        ],
      },
    ],
  };
  const gallery = collectReplyImages(parsed, (url) =>
    url.endsWith('.png') ? { kind: 'workspace', path: url } : undefined,
  );
  assert.equal(gallery.groups.length, 0);
  const input = replyMarkdownInput(body, gallery);
  assert.equal(input.markdown, undefined);
  assert.equal(input.document, gallery.document);

  const fallback = replyMarkdownInput(body, undefined);
  assert.equal(fallback.markdown, body);
  assert.equal(fallback.document, undefined);
});

test('block photos fit a narrow cell and tall captures shrink without cropping or upscaling', () => {
  assert.deepEqual(fitReplyImage({ width: 1200, height: 800 }, 138, 380), {
    width: 138,
    height: 92,
  });
  assert.deepEqual(fitReplyImage({ width: 800, height: 2400 }, 350, 360), {
    width: 120,
    height: 360,
  });
  assert.deepEqual(fitReplyImage({ width: 80, height: 50 }, 160, 360), { width: 80, height: 50 });
  assert.equal(fitReplyImage({ width: 0, height: 50 }, 160, 360), undefined);
  assert.equal(fitReplyImage({ width: 80, height: -1 }, 160, 360), undefined);
  assert.equal(fitReplyImage({ width: 80, height: 50 }, 0, 360), undefined);
  assert.equal(fitReplyImage({ width: 80, height: 50 }, 160, -1), undefined);
});

test('photo groups deduplicate aliases and preserve nested formatted linked images', () => {
  const image = (src: string) => ({ type: 'image' as const, src, alt: src });
  const linked = {
    type: 'paragraph' as const,
    content: [
      {
        type: 'link' as const,
        url: 'full.png',
        content: [{ type: 'strong' as const, content: [image('thumb.png')] }],
      },
    ],
  };
  const { document, groups, sources } = collectReplyImages(
    {
      blocks: [
        {
          type: 'paragraph',
          content: [
            image('a.png'),
            image('./a.png'),
            image('b.png'),
            image('c.png'),
            image('d.png'),
            image('e.png'),
          ],
        },
        linked,
        { type: 'paragraph', content: [image('f.png'), image('./f.png')] },
      ],
    },
    (path) => ({ kind: 'workspace', path: path.replace(/^\.\//, '') }),
    true,
  );
  assert.deepEqual(
    groups.map((group) => group.map((tile) => tile.label)),
    [['a.png', 'b.png', 'c.png', 'd.png', 'e.png'], ['f.png']],
  );
  assert.deepEqual(document.blocks[1], linked);
  assert.deepEqual(
    document.blocks.map((block) => block.type),
    ['custom', 'paragraph', 'custom'],
  );
  assert.equal(replyGallery(sources, groups[0][4].source).gallery?.index, 4);
});

test('iOS groups only adjacent standalone photos, preserving cells, captions and linked images', () => {
  const image = (src: string) => ({ type: 'image' as const, src, alt: src });
  const photo = (src: string) => ({ type: 'paragraph' as const, content: [image(src)] });
  const table = {
    type: 'table' as const,
    head: [{ content: [text('Compare')] }],
    rows: [[{ content: [image('cell.png')] }]],
  };
  const linked = {
    type: 'paragraph' as const,
    content: [{ type: 'link' as const, url: 'full.png', content: [image('thumbnail.png')] }],
  };
  const caption = { type: 'paragraph' as const, content: [text('See '), image('inline.png')] };
  const single = photo('single.png');
  const unresolved = photo('remote');
  const { document, groups, sources } = collectReplyImages(
    {
      blocks: [
        table,
        photo('a.png'),
        { type: 'paragraph' as const, content: [image('b.png'), text(' '), image('c.png')] },
        caption,
        linked,
        single,
        unresolved,
      ],
    },
    (path) => (path.endsWith('.png') ? { kind: 'workspace', path } : undefined),
    true,
  );
  assert.deepEqual(
    groups.map((group) => group.map((tile) => tile.label)),
    [['a.png', 'b.png', 'c.png']],
  );
  assert.deepEqual(document.blocks.slice(2), [caption, linked, single, unresolved]);
  assert.deepEqual(document.blocks[0], table);
  assert.equal(replyGallery(sources, groups[0][1].source).gallery?.index, 2);
});

test('a worker photo keeps its explicit preview target without exposing the tool name', () => {
  const image = { type: 'image' as const, src: 'attachment:shot', alt: 'tool-result-image-0' };
  const reports = attachmentReports([
    {
      first: {
        position: { kind: 'live' },
        turnId: 'turn',
        foldedWork: { reportedAttachments: [{ sessionId: 'worker', attachmentId: 'shot' }] },
      },
      text: '',
    } as HistoryRow,
  ]);
  const { sources } = collectReplyImages(
    { blocks: [{ type: 'paragraph', content: [image] }] },
    (url) => replyAttachment(url, 'home', 'turn', () => reports),
  );
  assert.deepEqual(sources, [{ kind: 'artifact', id: 'shot', sessionId: 'worker' }]);
  assert.equal(replyImageName(sources[0]!, image.alt, 'Original image'), 'Original image');
  assert.equal(replyImageName(sources[0]!, 'Layout B', 'Original image'), 'Layout B');
});

test('TextView outer labels use translated artifact names, including nested links', () => {
  const photo = (src: string, alt = 'tool-result-image-0') => ({
    type: 'image' as const,
    src,
    alt,
  });
  const single = photo('attachment:shot');
  const linked = photo('maka://session/worker/attachments/shot');
  const captioned = photo('attachment:shot', 'Design comparison');
  const external = photo('https://example.org/file.png');
  const document = {
    blocks: [
      { type: 'paragraph' as const, content: [single] },
      {
        type: 'paragraph' as const,
        content: [
          {
            type: 'link' as const,
            url: 'https://example.org',
            content: [{ type: 'strong' as const, content: [linked] }],
          },
          captioned,
          external,
          text('tool-result-image-0'),
        ],
      },
    ],
  };
  const resolve = (url: string) => replyAttachment(url, 'home', undefined, () => new Map());
  const display = collectReplyImages(document, resolve, true).document;
  normalizeReplyImageAlts(display, resolve, 'Localized original');
  assert.deepEqual(single, photo('attachment:shot', 'Localized original'));
  assert.deepEqual(linked, photo('maka://session/worker/attachments/shot', 'Localized original'));
  assert.equal(captioned.alt, 'Design comparison');
  assert.equal(external.alt, 'tool-result-image-0');
  assert.deepEqual(document.blocks[1]!.content.at(-1), text('tool-result-image-0'));
});
