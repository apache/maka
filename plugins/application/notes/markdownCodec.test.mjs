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

import test from 'node:test';
import assert from 'node:assert/strict';
import {
  dehydrateLiveBlocks,
  extractDocumentTitle,
  extractOutline,
  extractWikiLinks,
  formatTimestamp,
  hydrateLiveBlocks,
  joinFrontmatter,
  parseFrontmatterMeta,
  splitFrontmatter,
  updateFrontmatterStatus,
} from './ui/markdownCodec.ts';

test('splitFrontmatter, title extraction, and status updates skip fenced live blocks', () => {
  const leadingLiveBlock =
    '```maka-spec\n{"root":"card"}\n```\n\n# Real Title\n\nLinks [[Design]] and [[Roadmap|Q4]].';
  assert.equal(extractDocumentTitle(leadingLiveBlock, 'Fallback'), 'Real Title');
  assert.deepEqual(extractWikiLinks(leadingLiveBlock), ['Design', 'Roadmap']);

  const withFm =
    '---\ntitle: Architecture\nstatus: in-progress\ntags: [stage, notes]\npriority: P0\n---\n# Heading\nBody';
  const meta = parseFrontmatterMeta(withFm);
  assert.deepEqual(meta, {
    title: 'Architecture',
    status: 'in-progress',
    tags: ['stage', 'notes'],
    priority: 'P0',
  });

  const updated = updateFrontmatterStatus(withFm, 'done');
  assert.equal(parseFrontmatterMeta(updated).status, 'done');
  assert.equal(splitFrontmatter(updated).body, '# Heading\nBody');
  assert.equal(joinFrontmatter(null, '# Plain'), '# Plain');
});

test('hydrateLiveBlocks and dehydrateLiveBlocks round-trip all 6 live blocks cleanly', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Demo Review' }] },
      {
        type: 'codeBlock',
        attrs: { language: 'rust' },
        content: [{ type: 'text', text: 'fn main() {}' }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-video' },
        content: [
          {
            type: 'text',
            text: JSON.stringify({
              src: 'file:///tmp/demo.mp4',
              markers: [
                { time: 84, label: 'Drop' },
                { time: 12, label: 'Start' },
              ],
            }),
          },
        ],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-spec' },
        content: [{ type: 'text', text: '{"root":"card","elements":{}}' }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-callout' },
        content: [{ type: 'text', text: JSON.stringify({ tone: 'warning', text: 'Watch IME' }) }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-code-ref' },
        content: [
          {
            type: 'text',
            text: JSON.stringify({ path: 'src/lib.rs', startLine: 10, endLine: 24 }),
          },
        ],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-canvas' },
        content: [
          {
            type: 'text',
            text: JSON.stringify({
              strokes: [
                {
                  color: '#60A5FA',
                  points: [
                    [10, 10],
                    [80, 40],
                  ],
                },
              ],
            }),
          },
        ],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-web' },
        content: [
          { type: 'text', text: JSON.stringify({ url: 'https://example.com', title: 'Spec' }) },
        ],
      },
    ],
  };

  const hydrated = hydrateLiveBlocks(doc);
  assert.equal(hydrated.content[1].type, 'codeBlock');
  assert.equal(hydrated.content[2].type, 'makaVideo');
  assert.deepEqual(
    JSON.parse(hydrated.content[2].attrs.markersJson).map((m) => m.time),
    [12, 84],
  );
  assert.equal(hydrated.content[3].type, 'makaSpec');
  assert.equal(hydrated.content[4].type, 'makaCallout');
  assert.equal(hydrated.content[5].type, 'makaCodeRef');
  assert.equal(hydrated.content[6].type, 'makaCanvas');
  assert.equal(hydrated.content[7].type, 'makaWeb');

  const dehydrated = dehydrateLiveBlocks(hydrated);
  assert.deepEqual(
    dehydrated.content.slice(2).map((n) => n.attrs.language),
    ['maka-video', 'maka-spec', 'maka-callout', 'maka-code-ref', 'maka-canvas', 'maka-web'],
  );

  assert.deepEqual(extractOutline(hydrated), [{ level: 1, text: 'Demo Review', index: 0 }]);
  assert.equal(formatTimestamp(84), '01:24');
});
