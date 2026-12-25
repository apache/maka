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
import { collectReplyImages } from '../app/screens/chats/replyGallery.ts';

test('picture paragraphs become strips without swallowing prose, file links or code', () => {
  const text = (text: string) => ({ type: 'text' as const, text });
  const link = (url: string, label: string) => ({
    type: 'link' as const,
    url,
    content: [text(label)],
  });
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
