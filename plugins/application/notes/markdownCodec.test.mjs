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
import { renderLatexToSvg } from './ui/latexMath.ts';
import { buildNoteExportHtml } from './ui/noteExport.ts';
import {
  computeIncomingDiffHighlights,
  dehydrateLiveBlocks,
  extractDocumentTitle,
  extractOutline,
  extractWikiLinks,
  formatTimestamp,
  hydrateLiveBlocks,
  joinFrontmatter,
  parseFrontmatterMeta,
  serializeDocToMarkdown,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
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

  const outline = extractOutline(hydrated);
  assert.equal(outline.length, 1);
  assert.equal(outline[0].level, 1);
  assert.equal(outline[0].text, 'Demo Review');
  assert.equal(outline[0].index, 0);
  assert.equal(typeof outline[0].pos, 'number');
  assert.equal(outline[0].pos, 1);
  assert.equal(formatTimestamp(84), '01:24');
});

test('multi-line YAML tags list and empty frontmatter update cleanly', () => {
  const multiline =
    '---\ntitle: Multi\nstatus: todo\ntags:\n  - stage\n  - "agent-ax"\npriority: high\n---\n# Multi';
  const meta = parseFrontmatterMeta(multiline);
  assert.deepEqual(meta, {
    title: 'Multi',
    status: 'todo',
    tags: ['stage', 'agent-ax'],
    priority: 'high',
  });

  const emptyFm = '---\n---\n# Empty';
  const updatedEmpty = updateFrontmatterStatus(emptyFm, 'in-progress');
  assert.equal(parseFrontmatterMeta(updatedEmpty).status, 'in-progress');
  assert.equal(splitFrontmatter(updatedEmpty).body, '# Empty');
  assert.ok(!updatedEmpty.includes('---\n\nstatus:'), updatedEmpty);
});

test('serializeDocToMarkdown deterministically serializes blocks, tables, lists, marks, and live blocks without FFI', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Stage Plan' }] },
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Use ' },
          { type: 'text', text: 'Notes', marks: [{ type: 'bold' }] },
          { type: 'text', text: ' and ' },
          { type: 'text', text: 'code()', marks: [{ type: 'code' }] },
          { type: 'text', text: ' with ' },
          {
            type: 'text',
            text: 'docs',
            marks: [{ type: 'link', attrs: { href: 'https://example.com' } }],
          },
        ],
      },
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Caller intent (', marks: [{ type: 'bold' }] },
          { type: 'text', text: 'CallerIntent', marks: [{ type: 'bold' }, { type: 'code' }] },
          { type: 'text', text: ')', marks: [{ type: 'bold' }] },
          { type: 'text', text: ' in ' },
          {
            type: 'text',
            text: '@maka-agent/plugin-sdk',
            marks: [
              { type: 'code' },
              { type: 'link', attrs: { href: 'packages/plugin-sdk/README.md' } },
            ],
          },
        ],
      },
      {
        type: 'taskList',
        content: [
          {
            type: 'taskItem',
            attrs: { checked: true },
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'Ship Host service' }] },
            ],
          },
          {
            type: 'taskItem',
            attrs: { checked: false },
            content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Polish diff view' }] }],
          },
        ],
      },
      {
        type: 'table',
        content: [
          {
            type: 'tableRow',
            content: [
              {
                type: 'tableHeader',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Block' }] }],
              },
              {
                type: 'tableHeader',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Fence' }] }],
              },
            ],
          },
          {
            type: 'tableRow',
            content: [
              {
                type: 'tableCell',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Video' }] }],
              },
              {
                type: 'tableCell',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'maka-video' }] }],
              },
            ],
          },
        ],
      },
      {
        type: 'makaCallout',
        attrs: { tone: 'warning', text: 'Do not dump base64 into markdown.' },
      },
      {
        type: 'makaCodeRef',
        attrs: { path: 'src/lib.rs', startLine: 1, endLine: 20, label: 'Core' },
      },
    ],
  };

  const md = serializeDocToMarkdown(doc);
  assert.ok(md.includes('# Stage Plan'), md);
  assert.ok(md.includes('Use **Notes** and `code()` with [docs](https://example.com)'), md);
  assert.ok(
    md.includes(
      '**Caller intent (`CallerIntent`)** in [`@maka-agent/plugin-sdk`](packages/plugin-sdk/README.md)',
    ),
    md,
  );
  assert.ok(md.includes('- [x] Ship Host service'), md);
  assert.ok(md.includes('- [ ] Polish diff view'), md);
  assert.ok(md.includes('| Block | Fence |'), md);
  assert.ok(md.includes('```maka-callout'), md);
  assert.ok(md.includes('"tone":"warning"'), md);
  assert.ok(md.includes('"label":"Core"'), md);
  assert.ok(md.includes('```maka-code-ref'), md);
});

test('computeIncomingDiffHighlights reports changed line counts and inline ranges', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Intro' }] },
      { type: 'paragraph', content: [{ type: 'text', text: 'Unchanged line' }] },
      { type: 'paragraph', content: [{ type: 'text', text: 'Local edited line' }] },
    ],
  };
  const local = '# Intro\n\nUnchanged line\n\nLocal edited line';
  const incoming = '# Intro\n\nUnchanged line\n\nAgent revised line\nExtra summary';
  const diff = computeIncomingDiffHighlights(doc, local, incoming);
  assert.ok(diff.addedLines >= 1, JSON.stringify(diff));
  assert.ok(diff.removedLines >= 1, JSON.stringify(diff));
  assert.ok(diff.highlights.length >= 1, JSON.stringify(diff));
  for (const h of diff.highlights) {
    assert.ok(h.from < h.to, JSON.stringify(h));
  }
});

test('serializeDocToMarkdown escapes literal Markdown syntax while preserving [[WikiLinks]]', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: '*literal* _under_ `raw` [not a link] and [[Architecture]]' },
        ],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '# not heading' }],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '1. not ordered list' }],
      },
    ],
  };
  const md = serializeDocToMarkdown(doc);
  assert.ok(
    md.includes('\\*literal\\* \\_under\\_ \\`raw\\` \\[not a link\\] and [[Architecture]]'),
    md,
  );
  assert.ok(md.includes('\\# not heading'), md);
  assert.ok(md.includes('1\\. not ordered list'), md);
});

test('updateFrontmatterPriority and updateFrontmatterTags round-trip cleanly', () => {
  const base = '# Untitled\n\nBody';
  const withPriority = updateFrontmatterPriority(base, 'high');
  assert.equal(parseFrontmatterMeta(withPriority).priority, 'high');
  const withTags = updateFrontmatterTags(withPriority, ['notes', 'stage', 'notes']);
  assert.deepEqual(parseFrontmatterMeta(withTags).tags, ['notes', 'stage']);
  const cleared = updateFrontmatterPriority(withTags, null);
  assert.equal(parseFrontmatterMeta(cleared).priority, undefined);
  assert.deepEqual(parseFrontmatterMeta(cleared).tags, ['notes', 'stage']);

  // Empty YAML keys must NEVER consume the following key or closing --- delimiter.
  const emptyPriority = '---\npriority:\ntitle: Doc\n---\n# Doc';
  const updatedEmptyPriority = updateFrontmatterPriority(emptyPriority, 'medium');
  assert.equal(parseFrontmatterMeta(updatedEmptyPriority).title, 'Doc');
  assert.equal(parseFrontmatterMeta(updatedEmptyPriority).priority, 'medium');

  const emptyTagsAtEnd = '---\ntitle: Keep\ntags:\n---\n# Keep';
  const updatedEmptyTags = updateFrontmatterTags(emptyTagsAtEnd, ['alpha']);
  assert.equal(parseFrontmatterMeta(updatedEmptyTags).title, 'Keep');
  assert.deepEqual(parseFrontmatterMeta(updatedEmptyTags).tags, ['alpha']);
  assert.equal(splitFrontmatter(updatedEmptyTags).body, '# Keep');
});

test('serializeDocToMarkdown escapes pipes in table cells exactly once', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'table',
        content: [
          {
            type: 'tableRow',
            content: [
              {
                type: 'tableHeader',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'A|B' }] }],
              },
              {
                type: 'tableHeader',
                content: [
                  {
                    type: 'paragraph',
                    content: [{ type: 'text', text: 'x|y', marks: [{ type: 'code' }] }],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  };
  const md = serializeDocToMarkdown(doc);
  assert.ok(md.includes('| A\\|B | `x\\|y` |'), md);
});

test('hydrateLiveBlocks and dehydrateLiveBlocks round-trip Mermaid and LaTeX math blocks', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'codeBlock',
        attrs: { language: 'mermaid' },
        content: [{ type: 'text', text: 'flowchart LR\n  A --> B' }],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '$$\\frac{a+b}{c}$$' }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'latex' },
        content: [{ type: 'text', text: '\\sum_{i=1}^n i^2' }],
      },
    ],
  };
  const hydrated = hydrateLiveBlocks(doc);
  assert.deepEqual(
    hydrated.content.map((n) => n.type),
    ['makaMermaid', 'makaMath', 'makaMath'],
  );
  assert.equal(hydrated.content[0].attrs.source, 'flowchart LR\n  A --> B');
  assert.equal(hydrated.content[1].attrs.source, '\\frac{a+b}{c}');
  const dehydrated = dehydrateLiveBlocks(hydrated);
  assert.equal(dehydrated.content[0].attrs.language, 'mermaid');
  assert.equal(dehydrated.content[1].attrs.language, 'math');
});

test('renderLatexToSvg renders fractions, roots, Greek symbols, scripts, and matrices', () => {
  const res = renderLatexToSvg('\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}');
  assert.ok(res.svg.startsWith('<svg '), res.svg);
  assert.ok(res.svg.includes('<line '), res.svg);
  assert.ok(res.svg.includes('<path '), res.svg);
  assert.ok(res.svg.includes('±'), res.svg);
  assert.ok(res.width > 40 && res.height > 30);

  const matrix = renderLatexToSvg('\\begin{pmatrix} \\alpha & 0 \\\\ 0 & \\beta \\end{pmatrix}');
  assert.ok(matrix.svg.includes('α') && matrix.svg.includes('β'), matrix.svg);
});

test('buildNoteExportHtml compiles Markdown, inline/block math, Mermaid, and embedded assets', () => {
  const md = [
    '# Technical Spec',
    '',
    'Energy is $E = mc^2$ and see [[Design]].',
    '',
    '$$',
    '\\int_0^\\infty e^{-x^2} dx = \\frac{\\sqrt{\\pi}}{2}',
    '$$',
    '',
    '```mermaid',
    'flowchart LR',
    '  A --> B',
    '```',
    '',
    '![diagram](note-asset://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png)',
    '',
    '| Col A | Col B |',
    '| --- | --- |',
    '| 1 | 2 |',
  ].join('\n');

  const html = buildNoteExportHtml({
    markdown: md,
    assetDataUris: new Map([
      [
        'note-asset://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png',
        'data:image/png;base64,AAAA',
      ],
    ]),
    renderMermaidSvg: () => '<svg class="mock-mermaid"></svg>',
  });

  assert.ok(html.includes('<h1>Technical Spec</h1>'));
  assert.ok(html.includes('class="inline-math"'));
  assert.ok(html.includes('class="math-block"'));
  assert.ok(html.includes('class="mock-mermaid"'));
  assert.ok(html.includes('src="data:image/png;base64,AAAA"'));
  assert.ok(html.includes('<table><thead><tr><th>Col A</th><th>Col B</th></tr></thead>'));
  assert.ok(!md.includes('\\\\|'), md);
});
